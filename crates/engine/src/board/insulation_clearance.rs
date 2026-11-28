//! Pure case-A air-clearance sizing for IEC 60664-1:2007. No board geometry or compliance verdict.

// §4.2.3, not the full set of F.2 lookup rows. In particular, 5 kV is not preferred.
const PREFERRED_IMPULSE_MV: [u32; 9] = [330_000, 500_000, 800_000, 1_500_000, 2_500_000, 4_000_000, 6_000_000, 8_000_000, 12_000_000];
const BASE_ALTITUDE_M: i32 = 2_000;

// IEC 60664-1:2007 Table F.7a, peak-voltage keys with a case-A value (mV).
// Case B extends past 50 kV; those additional keys do not belong here.
const F7A_CASE_A_PEAK_MV: [u32; 30] = [
    40_000, 60_000, 100_000, 120_000, 150_000, 200_000, 250_000, 330_000, 400_000, 500_000, 600_000, 800_000, 1_000_000, 1_200_000, 1_500_000,
    2_000_000, 2_500_000, 3_000_000, 4_000_000, 5_000_000, 6_000_000, 8_000_000, 10_000_000, 12_000_000, 15_000_000, 20_000_000, 25_000_000,
    30_000_000, 40_000_000, 50_000_000,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OvervoltageCategory {
    I,
    II,
    III,
    IV,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImpulseBasis {
    /// The F.1 line-to-neutral basis for directly energized equipment, after any applicable
    /// supply-system exception in Annex B. This is not the pair voltage and cannot size
    /// functional insulation on its own.
    Mains { line_to_neutral_mv: u32, category: OvervoltageCategory },
    /// A separately established impulse withstand requirement (basic value for reinforced
    /// insulation; maximum expected impulse across the clearance for functional insulation).
    RequiredMv(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollutionDegree {
    One,
    Two,
    Three,
    Four,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Insulation {
    Functional,
    Basic,
    Supplementary,
    Reinforced,
    /// Apply §5.1.6's reinforced rule when the two barriers cannot be tested separately.
    DoubleNotSeparatelyTestable,
}

/// Resolved electrical inputs, not hints. A caller with missing intent must not supply zeros.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClearanceInput {
    pub impulse: ImpulseBasis,
    /// Largest applicable steady-state, recurring or temporary peak, already expressed in mV.
    pub governing_peak_mv: u32,
    /// Applied stress frequency in Hz; use zero only for known DC, not missing data.
    pub frequency_hz: u32,
    pub altitude_m: i32,
    pub pollution_degree: PollutionDegree,
    /// Whether the applicable F.2 note 3 printed-wiring column may be used.
    pub printed_wiring: bool,
    pub insulation: Insulation,
}

/// Validated view of a caller-supplied IEC 60664-1:2007 dataset. Persistence, source verification and
/// digest computation belong to the table loader, not the sizing routine.
#[derive(Debug)]
pub struct ClearanceTables<'a> {
    sha256: [u8; 32],
    mains: &'a [(u32, [u32; 4])],
    impulse: &'a [(u32, [u32; 3])],
    peak: &'a [(u32, u32)],
    altitude: &'a [(i32, u32)],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Table {
    F1,
    F2,
    F7a,
    A2,
}

impl Table {
    /// Table and the clause that invokes it for this calculation.
    pub const fn locator(self) -> (&'static str, &'static str) {
        match self {
            Self::F1 => ("F.1", "4.3.3.3"),
            Self::F2 => ("F.2", "5.1.2.2"),
            Self::F7a => ("F.7a", "5.1.2.3"),
            Self::A2 => ("A.2", "5.1.4"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearanceError {
    InvalidDataset(Table),
    MissingVoltage,
    FunctionalRequiresPairImpulse,
    UnsupportedFrequency,
    UnsupportedPollutionDegree,
    OutOfTable(Table),
    NoHigherPreferredImpulse,
    Overflow,
}

/// Provenance for the requirement, including both candidates even when one does not govern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClearanceDerivation {
    pub dataset_sha256: [u8; 32],
    /// F.1 line-to-neutral row upper bound and category, or `None` for an explicit impulse input.
    pub mains_row: Option<(u32, OvervoltageCategory)>,
    pub base_impulse_mv: u32,
    /// §5.1.6 may raise either of these two voltage requirements.
    pub required_impulse_mv: u32,
    pub required_peak_mv: u32,
    /// F.2 case A: voltage row and column used, plus whether note 3 was applied.
    pub impulse_row_mv: u32,
    pub impulse_column: PollutionDegree,
    pub printed_wiring_note_3: bool,
    pub impulse_clearance_nm: u32,
    /// F.7a case A: interpolation bracket (or the same row twice on an exact match).
    pub peak_rows_mv: [u32; 2],
    pub peak_clearance_nm: u32,
    /// A.2 ceiling row; at or below the base altitude the factor is 1 and no row is needed.
    pub altitude_row_m: Option<i32>,
    pub altitude_factor_percent: u32,
    pub required_clearance_nm: u32,
}

impl ClearanceDerivation {
    pub const METHOD: &'static str = "IEC 60664-1:2007 (edition 2.0), case A air clearance";
}

impl<'a> ClearanceTables<'a> {
    /// Row layouts: (F.1 mV, categories I–IV in mV), (F.2 mV, PD1–3 case-A nm),
    /// (F.7a mV, case-A nm), (A.2 m, factor as integer percent). Slices are in ascending key order.
    /// F.7a keys must be a contiguous run of published case-A breakpoints so interpolation
    /// cannot skip a row. The caller remains responsible for furnishing the published distances.
    pub fn new(
        sha256: [u8; 32],
        mains: &'a [(u32, [u32; 4])],
        impulse: &'a [(u32, [u32; 3])],
        peak: &'a [(u32, u32)],
        altitude: &'a [(i32, u32)],
    ) -> Result<Self, ClearanceError> {
        if !ordered(mains) || mains.iter().any(|(v, row)| *v == 0 || row.contains(&0) || !row.is_sorted()) {
            return Err(ClearanceError::InvalidDataset(Table::F1));
        }
        if !ordered(impulse) || impulse.iter().any(|(v, row)| *v == 0 || row.contains(&0) || !row.is_sorted()) {
            return Err(ClearanceError::InvalidDataset(Table::F2));
        }
        if !valid_peak_rows(peak) {
            return Err(ClearanceError::InvalidDataset(Table::F7a));
        }
        if !ordered(altitude) || altitude.first() != Some(&(BASE_ALTITUDE_M, 100)) || altitude.windows(2).any(|w| w[0].1 > w[1].1) {
            return Err(ClearanceError::InvalidDataset(Table::A2));
        }
        // Preserve monotone sizing in each column as stress rises, not merely within each row.
        if !ordered_columns(mains) {
            return Err(ClearanceError::InvalidDataset(Table::F1));
        }
        if !ordered_columns(impulse) {
            return Err(ClearanceError::InvalidDataset(Table::F2));
        }
        Ok(Self { sha256, mains, impulse, peak, altitude })
    }

    /// Select the larger F.2/F.7a distance, then apply the altitude factor, rounding up to nm.
    /// This is a table sizing result only: it does not check geometry, product-specific rules,
    /// partial discharge (F.7b), creepage, or the adequacy of the supplied voltage assumptions.
    pub fn derive(&self, input: ClearanceInput) -> Result<ClearanceDerivation, ClearanceError> {
        if input.frequency_hz > 30_000 {
            return Err(ClearanceError::UnsupportedFrequency);
        }
        if input.pollution_degree == PollutionDegree::Four {
            return Err(ClearanceError::UnsupportedPollutionDegree);
        }
        if input.governing_peak_mv == 0 {
            return Err(ClearanceError::MissingVoltage);
        }
        let (base_impulse_mv, mains_row) = match input.impulse {
            ImpulseBasis::Mains { .. } if input.insulation == Insulation::Functional => {
                return Err(ClearanceError::FunctionalRequiresPairImpulse);
            }
            ImpulseBasis::Mains { line_to_neutral_mv: 0, .. } | ImpulseBasis::RequiredMv(0) => return Err(ClearanceError::MissingVoltage),
            ImpulseBasis::Mains { line_to_neutral_mv, category } => {
                let &(row, values) = ceiling(self.mains, line_to_neutral_mv, Table::F1)?;
                let column = match category {
                    OvervoltageCategory::I => 0,
                    OvervoltageCategory::II => 1,
                    OvervoltageCategory::III => 2,
                    OvervoltageCategory::IV => 3,
                };
                (values[column], Some((row, category)))
            }
            ImpulseBasis::RequiredMv(value) => (value, None),
        };
        let reinforced = matches!(input.insulation, Insulation::Reinforced | Insulation::DoubleNotSeparatelyTestable);
        let required_impulse_mv = if reinforced { reinforced_impulse(base_impulse_mv)? } else { base_impulse_mv };
        let required_peak_mv = if reinforced { scale_up(input.governing_peak_mv, 160)? } else { input.governing_peak_mv };

        let &(impulse_row_mv, impulse_distances) = ceiling(self.impulse, required_impulse_mv, Table::F2)?;
        let printed_wiring_note_3 = input.printed_wiring && input.pollution_degree == PollutionDegree::Two && impulse_row_mv <= 1_000_000;
        let (impulse_column, impulse_clearance_nm) = match input.pollution_degree {
            PollutionDegree::Two if printed_wiring_note_3 => (PollutionDegree::One, impulse_distances[0].max(40_000)),
            PollutionDegree::One => (PollutionDegree::One, impulse_distances[0]),
            PollutionDegree::Two => (PollutionDegree::Two, impulse_distances[1]),
            PollutionDegree::Three => (PollutionDegree::Three, impulse_distances[2]),
            PollutionDegree::Four => return Err(ClearanceError::UnsupportedPollutionDegree),
        };
        let (peak_rows_mv, peak_clearance_nm) = peak_distance(self.peak, required_peak_mv)?;
        let (altitude_row_m, altitude_factor_percent) = if input.altitude_m <= BASE_ALTITUDE_M {
            (None, 100)
        } else {
            let &(row, factor) = ceiling(self.altitude, input.altitude_m, Table::A2)?;
            (Some(row), factor)
        };
        let required_clearance_nm = scale_up(impulse_clearance_nm.max(peak_clearance_nm), altitude_factor_percent)?;
        Ok(ClearanceDerivation {
            dataset_sha256: self.sha256,
            mains_row,
            base_impulse_mv,
            required_impulse_mv,
            required_peak_mv,
            impulse_row_mv,
            impulse_column,
            printed_wiring_note_3,
            impulse_clearance_nm,
            peak_rows_mv,
            peak_clearance_nm,
            altitude_row_m,
            altitude_factor_percent,
            required_clearance_nm,
        })
    }
}

fn ordered<K: Ord, V>(rows: &[(K, V)]) -> bool {
    !rows.is_empty() && rows.windows(2).all(|w| w[0].0 < w[1].0)
}

fn ordered_columns<const N: usize>(rows: &[(u32, [u32; N])]) -> bool {
    rows.windows(2).all(|w| w[0].1.iter().zip(w[1].1).all(|(lower, higher)| *lower <= higher))
}

fn ceiling<K: Ord, V>(rows: &[(K, V)], key: K, table: Table) -> Result<&(K, V), ClearanceError> {
    rows.get(rows.partition_point(|r| r.0 < key)).ok_or(ClearanceError::OutOfTable(table))
}

fn reinforced_impulse(mv: u32) -> Result<u32, ClearanceError> {
    match PREFERRED_IMPULSE_MV.binary_search(&mv) {
        Ok(i) => PREFERRED_IMPULSE_MV.get(i + 1).copied().ok_or(ClearanceError::NoHigherPreferredImpulse),
        Err(_) => scale_up(mv, 160),
    }
}

fn valid_peak_rows(rows: &[(u32, u32)]) -> bool {
    let Some(&(first_mv, _)) = rows.first() else { return false };
    let Ok(start) = F7A_CASE_A_PEAK_MV.binary_search(&first_mv) else { return false };
    let keys = &F7A_CASE_A_PEAK_MV[start..];
    rows.len() <= keys.len() && rows.iter().zip(keys).all(|(&(mv, nm), &key)| mv == key && nm != 0) && rows.windows(2).all(|w| w[0].1 <= w[1].1)
}

fn peak_distance(rows: &[(u32, u32)], mv: u32) -> Result<([u32; 2], u32), ClearanceError> {
    let i = rows.partition_point(|r| r.0 < mv);
    let &(high_mv, high_nm) = rows.get(i).ok_or(ClearanceError::OutOfTable(Table::F7a))?;
    // For stress below the first row, use that upper-bound row; never extrapolate a smaller distance.
    if i == 0 || high_mv == mv {
        return Ok(([high_mv, high_mv], high_nm));
    }
    let (low_mv, low_nm) = rows[i - 1];
    let numerator = u64::from(mv - low_mv) * u64::from(high_nm - low_nm);
    let increment = numerator.div_ceil(u64::from(high_mv - low_mv));
    let distance = u32::try_from(u64::from(low_nm) + increment).map_err(|_| ClearanceError::Overflow)?;
    Ok(([low_mv, high_mv], distance))
}

fn scale_up(value: u32, percent: u32) -> Result<u32, ClearanceError> {
    u32::try_from((u64::from(value) * u64::from(percent)).div_ceil(100)).map_err(|_| ClearanceError::Overflow)
}

#[cfg(test)]
mod tests;
