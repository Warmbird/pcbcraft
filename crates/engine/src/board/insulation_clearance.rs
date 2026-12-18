//! Case-A air-clearance sizing from a user-supplied spacing table. No geometry or compliance verdict.

use super::spacing_tables::{FieldCondition, LoadedSpacingTableSet, OvervoltageCategory, PollutionDegree, RowProvenance, SurfaceKind, TableKind};
use crate::creepage::InsulationType;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImpulseBasis {
    /// Supply basis, not the voltage across the pair.
    Mains { line_to_neutral_mv: u64, category: OvervoltageCategory },
    /// Separately established impulse across the pair (basic value before reinforcement).
    RequiredMv(u64),
}

/// Project-supplied preferred series and multiplier for peak and nonpreferred impulses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reinforcement<'a> {
    pub preferred_mv: &'a [u64],
    pub multiplier_ppm: u32,
}

/// Resolved pair inputs. Zero frequency means known DC, not an unknown frequency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClearanceInput<'a> {
    pub impulse: ImpulseBasis,
    pub governing_peak_mv: u64,
    pub frequency_hz: u64,
    pub altitude_m: u32,
    pub pollution_degree: PollutionDegree,
    pub surface: SurfaceKind,
    pub insulation: InsulationType,
    /// Required only for reinforced insulation. Double insulation needs separate resolution.
    pub reinforcement: Option<Reinforcement<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearanceError {
    NotSupplied,
    MissingFrequencyLimit,
    MissingReferenceAltitude,
    MissingVoltage,
    FunctionalRequiresPairImpulse,
    UnsupportedFrequency,
    UnsupportedPollutionDegree,
    OutOfTable(TableKind),
    UnresolvedDoubleInsulation,
    InvalidReinforcement,
    NoHigherPreferredImpulse,
    Overflow,
}

/// Retain the actual source rows, including both candidates even when one does not govern.
#[derive(Debug, PartialEq, Eq)]
pub struct ClearanceDerivation<'a> {
    pub method: &'static str,
    pub coverage: &'static str,
    pub dataset_sha256: &'a str,
    pub synthetic: bool,
    pub mains_row: Option<&'a RowProvenance>,
    pub base_impulse_mv: u64,
    pub required_impulse_mv: u64,
    pub required_peak_mv: u64,
    pub impulse_row: &'a RowProvenance,
    pub impulse_clearance_nm: i64,
    pub peak_rows: [&'a RowProvenance; 2],
    pub peak_clearance_nm: i64,
    pub altitude_row: Option<&'a RowProvenance>,
    pub altitude_factor_ppm: u32,
    pub required_clearance_nm: i64,
}

impl ClearanceDerivation<'_> {
    pub const METHOD: &'static str = "Case A air clearance: impulse ceiling, linear peak interpolation, altitude ceiling";
}

const UNITY: u32 = 1_000_000;

fn mv(volts: u32) -> u64 {
    u64::from(volts) * 1000
}

fn scale_up(value: u64, ppm: u32) -> Result<u64, ClearanceError> {
    u64::try_from((u128::from(value) * u128::from(ppm)).div_ceil(u128::from(UNITY))).map_err(|_| ClearanceError::Overflow)
}

/// Size one resolved pair. The user is responsible for applicability and completeness of the
/// series, including intermediate peak rows. This does not check creepage, partial discharge,
/// board geometry, product-specific exceptions or the adequacy of the input assumptions.
pub fn derive<'a>(dataset: Option<&'a LoadedSpacingTableSet>, input: ClearanceInput<'_>) -> Result<ClearanceDerivation<'a>, ClearanceError> {
    let dataset = dataset.ok_or(ClearanceError::NotSupplied)?;
    let tables = dataset.table_set();
    if input.frequency_hz > tables.metadata.max_frequency_hz.ok_or(ClearanceError::MissingFrequencyLimit)? {
        return Err(ClearanceError::UnsupportedFrequency);
    }
    if input.pollution_degree == PollutionDegree::Four {
        return Err(ClearanceError::UnsupportedPollutionDegree);
    }
    if input.governing_peak_mv == 0 {
        return Err(ClearanceError::MissingVoltage);
    }
    let (base_impulse_mv, mains_row) = match input.impulse {
        ImpulseBasis::Mains { .. } if input.insulation == InsulationType::Functional => return Err(ClearanceError::FunctionalRequiresPairImpulse),
        ImpulseBasis::Mains { line_to_neutral_mv: 0, .. } | ImpulseBasis::RequiredMv(0) => return Err(ClearanceError::MissingVoltage),
        ImpulseBasis::Mains { line_to_neutral_mv, category } => {
            let row = tables
                .rated_impulse
                .iter()
                .find(|r| r.overvoltage_category == category && mv(r.max_line_to_neutral_rms_v) >= line_to_neutral_mv)
                .ok_or(ClearanceError::OutOfTable(TableKind::RatedImpulse))?;
            (mv(row.rated_impulse_v), Some(&row.provenance))
        }
        ImpulseBasis::RequiredMv(value) => (value, None),
    };
    let (required_impulse_mv, required_peak_mv) = match input.insulation {
        InsulationType::Double => return Err(ClearanceError::UnresolvedDoubleInsulation),
        InsulationType::Reinforced => {
            let Reinforcement { preferred_mv, multiplier_ppm } = input.reinforcement.ok_or(ClearanceError::InvalidReinforcement)?;
            if multiplier_ppm <= UNITY || preferred_mv.is_empty() || preferred_mv[0] == 0 || preferred_mv.windows(2).any(|w| w[0] >= w[1]) {
                return Err(ClearanceError::InvalidReinforcement);
            }
            let impulse = match preferred_mv.binary_search(&base_impulse_mv) {
                Ok(i) => *preferred_mv.get(i + 1).ok_or(ClearanceError::NoHigherPreferredImpulse)?,
                Err(_) => scale_up(base_impulse_mv, multiplier_ppm)?,
            };
            (impulse, scale_up(input.governing_peak_mv, multiplier_ppm)?)
        }
        InsulationType::Functional | InsulationType::Basic | InsulationType::Supplementary => {
            if input.reinforcement.is_some() {
                return Err(ClearanceError::InvalidReinforcement);
            }
            (base_impulse_mv, input.governing_peak_mv)
        }
    };
    // A surface-specific series overrides the generic series as a whole. Do not silently
    // fall back to a different series if the selected one runs out of voltage coverage.
    let applicable = |r: &&super::spacing_tables::ImpulseClearanceRow| {
        r.field_condition == FieldCondition::Inhomogeneous && r.pollution_degree == input.pollution_degree
    };
    let mut rows = tables.impulse_clearance.iter().filter(applicable);
    let surface = rows.clone().any(|r| r.surface == Some(input.surface)).then_some(input.surface);
    let impulse = rows
        .find(|r| r.surface == surface && mv(r.rated_impulse_v) >= required_impulse_mv)
        .ok_or(ClearanceError::OutOfTable(TableKind::ImpulseClearance))?;
    let mut peaks = tables.steady_state_clearance.iter().filter(|r| r.field_condition == FieldCondition::Inhomogeneous);
    let lower = peaks.clone().take_while(|r| mv(r.peak_v) < required_peak_mv).last();
    let high = peaks.find(|r| mv(r.peak_v) >= required_peak_mv).ok_or(ClearanceError::OutOfTable(TableKind::SteadyStateClearance))?;
    let low = lower.filter(|_| mv(high.peak_v) != required_peak_mv).unwrap_or(high);
    let peak_clearance_nm = if low.peak_v == high.peak_v {
        high.clearance_nm
    } else {
        // Validated distances are monotone and at most 1e9 nm; voltage spans at most 1e10 mV.
        let numerator = (required_peak_mv - mv(low.peak_v)) * (high.clearance_nm - low.clearance_nm).unsigned_abs();
        low.clearance_nm + i64::try_from(numerator.div_ceil(mv(high.peak_v - low.peak_v))).map_err(|_| ClearanceError::Overflow)?
    };
    let reference = tables.metadata.reference_altitude_m.ok_or(ClearanceError::MissingReferenceAltitude)?;
    let (altitude_row, altitude_factor_ppm) = if input.altitude_m <= reference {
        (None, UNITY)
    } else {
        let row = tables
            .altitude_factors
            .iter()
            .find(|r| r.altitude_m >= input.altitude_m)
            .ok_or(ClearanceError::OutOfTable(TableKind::AltitudeFactors))?;
        (Some(&row.provenance), row.factor_ppm)
    };
    let governing = impulse.clearance_nm.max(peak_clearance_nm);
    let required_clearance_nm = i64::try_from(scale_up(governing.unsigned_abs(), altitude_factor_ppm)?).map_err(|_| ClearanceError::Overflow)?;
    Ok(ClearanceDerivation {
        method: ClearanceDerivation::METHOD,
        coverage: "One pair, inhomogeneous field, supplied rows only; no geometry, creepage or compliance check",
        dataset_sha256: dataset.checksum_sha256(),
        synthetic: tables.metadata.synthetic,
        mains_row,
        base_impulse_mv,
        required_impulse_mv,
        required_peak_mv,
        impulse_row: &impulse.provenance,
        impulse_clearance_nm: impulse.clearance_nm,
        peak_rows: [&low.provenance, &high.provenance],
        peak_clearance_nm,
        altitude_row,
        altitude_factor_ppm,
        required_clearance_nm,
    })
}

#[cfg(test)]
mod tests;
