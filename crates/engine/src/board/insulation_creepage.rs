//! Surface-distance sizing for one resolved pair, not measurement or a compliance check.

use super::materials::MaterialGroup;
use super::spacing_tables::{LoadedSpacingTableSet, PollutionDegree, RowProvenance, SurfaceKind};
use crate::creepage::InsulationType;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreepageInput {
    /// Effective working RMS voltage across this pair, not a supply rating.
    pub working_rms_mv: u64,
    /// Zero means known DC.
    pub frequency_hz: u64,
    pub pollution_degree: PollutionDegree,
    pub surface: SurfaceKind,
    pub material_group: Option<MaterialGroup>,
    pub insulation: InsulationType,
    /// Project-supplied factor for reinforced insulation only.
    pub reinforcement_ppm: Option<u32>,
    /// Already resolved for this insulation type; never substitute measured copper spacing.
    pub required_clearance_nm: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreepageError {
    NotSupplied,
    MissingFrequencyLimit,
    UnsupportedFrequency,
    UnsupportedPollutionDegree,
    MissingVoltage,
    MissingMaterialGroup,
    InvalidClearance,
    InvalidReinforcement,
    UnresolvedDoubleInsulation,
    OutOfTable,
    Overflow,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CreepageDerivation<'a> {
    pub method: &'static str,
    pub coverage: &'static str,
    pub dataset_sha256: &'a str,
    pub synthetic: bool,
    pub input: CreepageInput,
    /// Repeated for a single-row lookup.
    pub rows: [&'a RowProvenance; 2],
    pub interpolated_nm: i64,
    pub scaled_nm: i64,
    pub required_creepage_nm: i64,
}

/// Use only the matching validated series. The caller establishes applicability and
/// completeness of the supplied rows and resolves clearance independently.
pub fn derive(dataset: Option<&LoadedSpacingTableSet>, input: CreepageInput) -> Result<CreepageDerivation<'_>, CreepageError> {
    let dataset = dataset.ok_or(CreepageError::NotSupplied)?;
    let tables = dataset.table_set();
    if input.frequency_hz > tables.metadata.max_frequency_hz.ok_or(CreepageError::MissingFrequencyLimit)? {
        return Err(CreepageError::UnsupportedFrequency);
    }
    if input.pollution_degree == PollutionDegree::Four {
        return Err(CreepageError::UnsupportedPollutionDegree);
    }
    if input.working_rms_mv == 0 {
        return Err(CreepageError::MissingVoltage);
    }
    if input.required_clearance_nm <= 0 {
        return Err(CreepageError::InvalidClearance);
    }
    const UNITY: u32 = 1_000_000;
    let factor = match (input.insulation, input.reinforcement_ppm) {
        (InsulationType::Double, _) => return Err(CreepageError::UnresolvedDoubleInsulation),
        (InsulationType::Reinforced, Some(ppm)) if ppm > UNITY => ppm,
        (InsulationType::Functional | InsulationType::Basic | InsulationType::Supplementary, None) => UNITY,
        _ => return Err(CreepageError::InvalidReinforcement),
    };
    let mut lower = None;
    let mut upper = None;
    for row in &tables.creepage {
        if row.surface != input.surface || row.pollution_degree != input.pollution_degree {
            continue;
        }
        // Validation disallows mixed material-independent and material-specific series.
        if let Some(group) = row.material_group {
            if input.material_group.ok_or(CreepageError::MissingMaterialGroup)? != group {
                continue;
            }
        }
        if u64::from(row.rms_v) * 1000 >= input.working_rms_mv {
            upper = Some(row);
            break;
        }
        lower = Some(row);
    }
    let high = upper.ok_or(CreepageError::OutOfTable)?;
    let low = lower.filter(|_| input.working_rms_mv != u64::from(high.rms_v) * 1000).unwrap_or(high);
    let interpolated_nm = if low.rms_v == high.rms_v {
        high.creepage_nm
    } else {
        // Validated monotone series: span <= 10^10 mV, rise <= 10^9 nm; product fits u64.
        let offset = input.working_rms_mv - u64::from(low.rms_v) * 1000;
        let span = u64::from(high.rms_v - low.rms_v) * 1000;
        let rise = (high.creepage_nm - low.creepage_nm).unsigned_abs();
        low.creepage_nm + i64::try_from((offset * rise).div_ceil(span)).map_err(|_| CreepageError::Overflow)?
    };
    // At most 10^9 nm times a u32 factor fits i64.
    let scaled_nm = (interpolated_nm * i64::from(factor) + i64::from(UNITY) - 1) / i64::from(UNITY);
    Ok(CreepageDerivation {
        method: "Linear RMS interpolation, upward nm rounding, project reinforcement, clearance floor",
        coverage: "One pair, supplied surface series only; no path measurement or compliance verdict",
        dataset_sha256: dataset.checksum_sha256(),
        synthetic: tables.metadata.synthetic,
        input,
        rows: [&low.provenance, &high.provenance],
        interpolated_nm,
        scaled_nm,
        required_creepage_nm: scaled_nm.max(input.required_clearance_nm),
    })
}

#[cfg(test)]
mod tests;
