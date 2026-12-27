//! Board-owned sizing and current intent. Nothing here adds electrical connectivity.

mod commands;
mod membership;
pub mod resolve;
#[cfg(test)]
mod resolve_tests;
#[cfg(test)]
pub(crate) mod tests;

use super::{matching_groups::PadRef, track};
use crate::{
    Project,
    net_classes::Property,
    nets::intent::{ExactDecimal, named_rows},
};
pub(crate) use commands::{COMMANDS, field_schema, plan, validate_field};
pub use resolve::{
    BranchCandidate, BranchConflict, BranchHealth, BranchQueryResult, BranchResolution, BranchWarning, CandidateStatus, DimensionProvenance,
    LayerWidthDerivation, LayerWidthResolution, SelectedSource, ViaCountDerivation, ViaResolution, WidthResolution,
};
use serde::{Deserialize, Serialize, de};
use uuid::Uuid;

/// Author a new branch on one persistent net.
pub const CREATE: &str = "net_branches.create";
/// Confirm and replace all authored fields of an existing branch.
pub const UPDATE: &str = "net_branches.update";
/// Remove intent, leaving the net and all copper alone.
pub const REMOVE: &str = "net_branches.remove";
/// Inspect authored intent against live board membership.
pub const INSPECT: &str = "net_branches.inspect";
/// Preview or commit an ordered list in one history step.
pub const APPLY: &str = "net_branches.apply";

const MAX_BRANCHES: usize = 512;
const MAX_PADS: usize = 256;

/// Branch mutations use the same captured-snapshot worker as matching group edits.
pub fn is_edit(command: &str) -> bool {
    matches!(command, CREATE | UPDATE | REMOVE | APPLY)
}

/// Provenance is descriptive, never permission to edit or a precedence rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Origin {
    User,
    Agent,
    Import,
}

impl<'de> Deserialize<'de> for Origin {
    /// Accept only canonical string provenance so native loading and apply reject object-shaped enums.
    fn deserialize<D: de::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let text = String::deserialize(de)?;
        match text.as_str() {
            "user" => Ok(Self::User),
            "agent" => Ok(Self::Agent),
            "import" => Ok(Self::Import),
            _ => Err(de::Error::unknown_variant(&text, &["user", "agent", "import"])),
        }
    }
}

/// Stable native record. Read only through the closed, named-field decoders below.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NetBranch {
    pub(crate) id: Uuid,
    pub(crate) revision: u32,
    pub(crate) name: String,
    pub(crate) net: Uuid,
    #[serde(default, skip_serializing_if = "zero")]
    pub(super) net_splits_seen: u32,
    #[serde(deserialize_with = "named_rows")]
    pub(crate) pads: Vec<PadRef>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub(super) preferred_width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub(super) min_width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub(super) max_width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub(super) preferred_via_diameter_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub(super) preferred_via_drill_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub(super) min_via_diameter_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub(super) min_via_drill_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub(super) min_via_count: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub(super) current_a: Option<ExactDecimal>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub(super) temp_rise_k: Option<ExactDecimal>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    origin: Option<Origin>,
}

/// Omit the initial lineage watermark.
fn zero(n: &u32) -> bool {
    *n == 0
}

/// Omission, not an explicit null, expresses missing intent.
fn present<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

/// The board array must be nonempty if present, ordered and strictly map-only.
pub(crate) fn stored<'de, D: de::Deserializer<'de>>(de: D) -> Result<Option<Vec<NetBranch>>, D::Error> {
    let rows: Vec<NetBranch> = named_rows(de)?;
    if !(1..=MAX_BRANCHES).contains(&rows.len()) || !rows.windows(2).all(|w| w[0].id < w[1].id) {
        return Err(de::Error::custom("net_branches requires 1–512 records in strictly increasing UUID order"));
    }
    for row in &rows {
        row.validate().map_err(|reason| de::Error::custom(reason.code()))?;
    }
    Ok(Some(rows))
}

/// Check references without requiring historical pads to exist or retired nets to be active.
/// Later class/rule changes do not rewrite or invalidate already saved intent.
pub(crate) fn validate_stored(rows: &[NetBranch], project: &Project) -> Result<(), String> {
    let splits = membership::split_counts(project);
    let local: std::collections::BTreeSet<_> = membership::local_ids(project).into_values().collect();
    let high_water = project.allocation_high_water();
    for row in rows {
        if !project.net_registry.has_canonical_record(row.net) && !local.contains(&row.net) {
            return Err("Unknown persistent net in net_branches".into());
        }
        if row.net_splits_seen > splits.get(&row.net).copied().unwrap_or_default() {
            return Err("Net branch watermark exceeds recorded lineage".into());
        }
        if let Some(pad) = row.pads.iter().find(|pad| pad.footprint_id() > high_water) {
            return Err(format!("Net branch pad footprint-{} is above the numeric ID watermark", pad.footprint_id()));
        }
    }
    Ok(())
}

/// Stable command refusal codes, also used for native record diagnostics.
#[derive(Clone, Copy, Debug)]
enum Refusal {
    InvalidRecord,
    InvalidName,
    InvalidNote,
    TooFewPads,
    TooManyPads,
    DuplicatePad,
    UnsortedPads,
    MissingIntent,
    InvalidWidth,
    InvalidViaDiameter,
    InvalidViaDrill,
    InvalidViaCount,
    InvalidCurrent,
    InvalidRise,
    AnnularRing,
    UnknownNet,
    NetInactive,
    PadMissing,
    PadUnassigned,
    PadWrongNet,
    UnknownBranch,
    TooManyBranches,
    RevisionOverflow,
    InvalidOperation,
}

impl Refusal {
    /// Public machine-readable reason, independent of error text.
    fn code(self) -> &'static str {
        match self {
            Self::InvalidRecord => "invalid_record",
            Self::InvalidName => "invalid_name",
            Self::InvalidNote => "invalid_note",
            Self::TooFewPads => "too_few_pads",
            Self::TooManyPads => "too_many_pads",
            Self::DuplicatePad => "duplicate_pad",
            Self::UnsortedPads => "unsorted_pads",
            Self::MissingIntent => "missing_intent",
            Self::InvalidWidth => "invalid_width",
            Self::InvalidViaDiameter => "invalid_via_diameter",
            Self::InvalidViaDrill => "invalid_via_drill",
            Self::InvalidViaCount => "invalid_via_count",
            Self::InvalidCurrent => "invalid_current",
            Self::InvalidRise => "invalid_temp_rise",
            Self::AnnularRing => "annular_ring",
            Self::UnknownNet => "unknown_net",
            Self::NetInactive => "net_inactive",
            Self::PadMissing => "pad_missing",
            Self::PadUnassigned => "pad_unassigned",
            Self::PadWrongNet => "pad_wrong_net",
            Self::UnknownBranch => "unknown_branch",
            Self::TooManyBranches => "too_many_branches",
            Self::RevisionOverflow => "revision_overflow",
            Self::InvalidOperation => "invalid_operation",
        }
    }
}

impl NetBranch {
    /// Validate intrinsic constraints on both read and edit, independently of mutable project state.
    fn validate(&self) -> Result<(), Refusal> {
        if self.id.is_nil() || self.net.is_nil() || self.revision == 0 {
            return Err(Refusal::InvalidRecord);
        }
        if self.name.trim() != self.name || !(1..=200).contains(&self.name.chars().count()) || self.name.chars().any(char::is_control) {
            return Err(Refusal::InvalidName);
        }
        if self.note.as_ref().is_some_and(|s| s.chars().count() > 500) {
            return Err(Refusal::InvalidNote);
        }
        if self.pads.len() < 2 {
            return Err(Refusal::TooFewPads);
        }
        if self.pads.len() > MAX_PADS {
            return Err(Refusal::TooManyPads);
        }
        if self.pads.windows(2).any(|w| w[0] == w[1]) {
            return Err(Refusal::DuplicatePad);
        }
        if !self.pads.is_sorted() {
            return Err(Refusal::UnsortedPads);
        }
        if self.current_a.as_ref().is_some_and(|n| !n.is_positive()) {
            return Err(Refusal::InvalidCurrent);
        }
        if self.temp_rise_k.as_ref().is_some_and(|n| !n.is_positive()) {
            return Err(Refusal::InvalidRise);
        }
        if self.min_via_count.is_some_and(|n| !(1..=64).contains(&n)) {
            return Err(Refusal::InvalidViaCount);
        }
        let sizes = [
            self.preferred_width_nm,
            self.min_width_nm,
            self.max_width_nm,
            self.preferred_via_diameter_nm,
            self.preferred_via_drill_nm,
            self.min_via_diameter_nm,
            self.min_via_drill_nm,
        ];
        if self.current_a.is_none() && self.min_via_count.is_none() && sizes.iter().all(Option::is_none) {
            return Err(Refusal::MissingIntent);
        }
        self.sizes(None)
    }

    /// Check all authored bounds, then prove a legal via exists even for partial input. Hard
    /// minima and maxima come from the existing board/class resolution, not from preferences.
    fn sizes(&self, rules: Option<&crate::net_classes::Resolution>) -> Result<(), Refusal> {
        use Property::{MaxViaDiameterNm, MaxViaDrillNm, MinAnnularRingNm, MinTrackWidthNm, MinViaDiameterNm, MinViaDrillNm};
        let bound = |key: Property, fallback| rules.and_then(|r| r.values.get(&key).copied().flatten()).unwrap_or(fallback);
        let min = bound(MinTrackWidthNm, 0).max(track::MIN_WIDTH_NM);
        let low = self.min_width_nm.unwrap_or(min);
        let high = self.max_width_nm.unwrap_or(track::MAX_WIDTH_NM);
        if low < min || high > track::MAX_WIDTH_NM || low > high || self.preferred_width_nm.is_some_and(|n| !(low..=high).contains(&n)) {
            return Err(Refusal::InvalidWidth);
        }
        let d_min = bound(MinViaDiameterNm, track::MIN_VIA_DRILL_NM + 1);
        let d_max = bound(MaxViaDiameterNm, track::MAX_VIA_DIAMETER_NM);
        let h_min = bound(MinViaDrillNm, track::MIN_VIA_DRILL_NM);
        let h_max = bound(MaxViaDrillNm, track::MAX_VIA_DIAMETER_NM - 1);
        let diameter = self.min_via_diameter_nm.unwrap_or(d_min);
        let drill = self.min_via_drill_nm.unwrap_or(h_min);
        if !(d_min..=d_max).contains(&diameter) || self.preferred_via_diameter_nm.is_some_and(|n| !(diameter..=d_max).contains(&n)) {
            return Err(Refusal::InvalidViaDiameter);
        }
        if !(h_min..=h_max).contains(&drill) || self.preferred_via_drill_nm.is_some_and(|n| !(drill..=h_max).contains(&n)) {
            return Err(Refusal::InvalidViaDrill);
        }
        let gap = (2 * bound(MinAnnularRingNm, 0)).max(1);
        if self.min_via_diameter_nm.is_some_and(|d| d - drill < gap)
            || self.preferred_via_diameter_nm.unwrap_or(d_max) - self.preferred_via_drill_nm.unwrap_or(drill) < gap
        {
            return Err(Refusal::AnnularRing);
        }
        Ok(())
    }
}
