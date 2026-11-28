use super::*;

// Selected rows for focused fixtures, not the production table bundle. Sources: IEC 60664-1:2007
// Annex F/A, STD-2369 (F.1), STD-0569/0026 (F.2), STD-1063 (F.7a), STD-1527 (A.2).
const DIGEST: [u8; 32] = [0xa7; 32];
const MAINS: &[(u32, [u32; 4])] = &[(300_000, [1_500_000, 2_500_000, 4_000_000, 6_000_000])];
const IMPULSE: &[(u32, [u32; 3])] = &[
    (330_000, [10_000, 200_000, 800_000]),
    (800_000, [100_000, 200_000, 800_000]),
    (1_500_000, [500_000, 500_000, 800_000]),
    (2_000_000, [1_000_000; 3]),
    (2_500_000, [1_500_000; 3]),
    (4_000_000, [3_000_000; 3]),
    (5_000_000, [4_000_000; 3]),
    (6_000_000, [5_500_000; 3]),
    (8_000_000, [8_000_000; 3]),
    (12_000_000, [14_000_000; 3]),
];
const PEAK: &[(u32, u32)] = &[
    (330_000, 10_000),
    (400_000, 20_000),
    (500_000, 40_000),
    (600_000, 60_000),
    (800_000, 130_000),
    (1_000_000, 260_000),
    (1_200_000, 420_000),
    (1_500_000, 760_000),
    (2_000_000, 1_270_000),
    (2_500_000, 1_800_000),
    (3_000_000, 2_400_000),
    (4_000_000, 3_800_000),
    (5_000_000, 5_700_000),
    (6_000_000, 7_900_000),
];
const ALTITUDE: &[(i32, u32)] = &[(2_000, 100), (3_000, 114)];

fn tables() -> Result<ClearanceTables<'static>, ClearanceError> {
    ClearanceTables::new(DIGEST, MAINS, IMPULSE, PEAK, ALTITUDE)
}

fn basic() -> ClearanceInput {
    // 230/400 V three-phase: use 230 V for F.1, but the pair peak (400 V rms) for F.7a.
    ClearanceInput {
        impulse: ImpulseBasis::Mains { line_to_neutral_mv: 230_000, category: OvervoltageCategory::III },
        governing_peak_mv: 565_686,
        frequency_hz: 50,
        altitude_m: 2_000,
        pollution_degree: PollutionDegree::Two,
        printed_wiring: false,
        insulation: Insulation::Basic,
    }
}

#[test]
fn mains_case_a_names_rows_and_sizes_basic_clearance() -> Result<(), ClearanceError> {
    let out = tables()?.derive(basic())?;
    assert_eq!(out.dataset_sha256, DIGEST);
    assert_eq!(out.mains_row, Some((300_000, OvervoltageCategory::III)));
    assert_eq!(out.base_impulse_mv, 4_000_000);
    assert_eq!(out.impulse_row_mv, 4_000_000);
    assert_eq!(out.impulse_column, PollutionDegree::Two);
    assert_eq!(out.peak_rows_mv, [500_000, 600_000]);
    assert_eq!(out.altitude_row_m, None);
    assert_eq!(out.required_clearance_nm, 3_000_000);
    Ok(())
}

#[test]
fn impulse_clearance_uses_f2_ceiling_between_rows() -> Result<(), ClearanceError> {
    let tables = tables()?;
    // The exact row must not round up; 1 mV above it must use the next row, not interpolate.
    for (impulse_mv, row_mv, clearance_nm) in [(1_500_000, 1_500_000, 500_000), (1_500_001, 2_000_000, 1_000_000)] {
        let out = tables.derive(ClearanceInput { impulse: ImpulseBasis::RequiredMv(impulse_mv), governing_peak_mv: 500_000, ..basic() })?;
        assert_eq!(out.required_impulse_mv, impulse_mv);
        assert_eq!(out.impulse_row_mv, row_mv);
        assert_eq!(out.impulse_column, PollutionDegree::Two);
        assert_eq!(out.impulse_clearance_nm, clearance_nm);
        assert_eq!(out.peak_clearance_nm, 40_000);
        assert_eq!(out.required_clearance_nm, clearance_nm);
    }
    Ok(())
}

#[test]
fn functional_requires_explicit_pair_impulse() -> Result<(), ClearanceError> {
    let tables = tables()?;
    let mains = ClearanceInput { impulse: ImpulseBasis::Mains { line_to_neutral_mv: 230_000, category: OvervoltageCategory::II }, ..basic() };
    let equipment = tables.derive(mains)?;
    assert_eq!(equipment.base_impulse_mv, 2_500_000);
    assert_eq!(equipment.required_clearance_nm, 1_500_000);

    let functional = ClearanceInput { insulation: Insulation::Functional, ..mains };
    assert_eq!(tables.derive(functional), Err(ClearanceError::FunctionalRequiresPairImpulse));
    assert_eq!(tables.derive(ClearanceInput { impulse: ImpulseBasis::RequiredMv(0), ..functional }), Err(ClearanceError::MissingVoltage));
    let pair = tables.derive(ClearanceInput { impulse: ImpulseBasis::RequiredMv(4_000_000), ..functional })?;
    assert_eq!(pair.mains_row, None);
    assert_eq!(pair.base_impulse_mv, 4_000_000);
    assert_eq!(pair.impulse_row_mv, 4_000_000);
    assert_eq!(pair.required_clearance_nm, 3_000_000);
    Ok(())
}

#[test]
fn altitude_applies_after_selecting_governing_distance() -> Result<(), ClearanceError> {
    let tables = tables()?;
    for altitude_m in [2_001, 3_000] {
        let out = tables.derive(ClearanceInput { altitude_m, ..basic() })?;
        assert_eq!(out.altitude_row_m, Some(3_000));
        assert_eq!(out.altitude_factor_percent, 114);
        assert_eq!(out.required_clearance_nm, 3_420_000);
    }
    let out = tables.derive(ClearanceInput { altitude_m: 3_000, governing_peak_mv: 4_500_000, ..basic() })?;
    assert_eq!(out.required_clearance_nm, 5_415_000);
    Ok(())
}

#[test]
fn reinforced_uses_next_preferred_impulse_not_next_table_row() -> Result<(), ClearanceError> {
    let tables = tables()?;
    for insulation in [Insulation::Reinforced, Insulation::DoubleNotSeparatelyTestable] {
        let out = tables.derive(ClearanceInput { insulation, ..basic() })?;
        assert_eq!(out.required_impulse_mv, 6_000_000);
        assert_eq!(out.required_peak_mv, 905_098);
        assert_eq!(out.required_clearance_nm, 5_500_000);
    }
    Ok(())
}

#[test]
fn reinforced_nonpreferred_impulse_uses_one_hundred_sixty_percent() -> Result<(), ClearanceError> {
    let out = tables()?.derive(ClearanceInput {
        impulse: ImpulseBasis::RequiredMv(5_000_000),
        governing_peak_mv: 500_000,
        insulation: Insulation::Reinforced,
        ..basic()
    })?;
    assert_eq!(out.mains_row, None);
    assert_eq!(out.required_impulse_mv, 8_000_000);
    assert_eq!(out.required_peak_mv, 800_000);
    assert_eq!(out.peak_rows_mv, [800_000, 800_000]);
    assert_eq!(out.required_clearance_nm, 8_000_000);
    Ok(())
}

#[test]
fn printed_wiring_pd2_uses_pd1_but_not_below_40_micrometres() -> Result<(), ClearanceError> {
    let tables = tables()?;
    let input = ClearanceInput { impulse: ImpulseBasis::RequiredMv(800_000), governing_peak_mv: 500_000, printed_wiring: true, ..basic() };
    let out = tables.derive(input)?;
    assert_eq!(out.required_clearance_nm, 100_000);
    assert_eq!(out.impulse_column, PollutionDegree::One);
    assert!(out.printed_wiring_note_3);
    let bare = tables.derive(ClearanceInput { printed_wiring: false, ..input })?;
    assert_eq!(bare.required_clearance_nm, 200_000);
    assert!(!bare.printed_wiring_note_3);
    let floor = tables.derive(ClearanceInput { impulse: ImpulseBasis::RequiredMv(330_000), governing_peak_mv: 330_000, ..input })?;
    assert_eq!(floor.required_clearance_nm, 40_000);
    Ok(())
}

#[test]
fn peak_governs_and_interpolation_rounds_up() -> Result<(), ClearanceError> {
    let tables = tables()?;
    let out = tables.derive(ClearanceInput { governing_peak_mv: 4_500_001, ..basic() })?;
    assert_eq!(out.impulse_clearance_nm, 3_000_000);
    assert_eq!(out.peak_rows_mv, [4_000_000, 5_000_000]);
    assert_eq!(out.peak_clearance_nm, 4_750_002);
    assert_eq!(out.required_clearance_nm, 4_750_002);
    Ok(())
}

#[test]
fn peak_rejects_missing_breakpoint_and_preserves_adjacent_interpolation() -> Result<(), ClearanceError> {
    let low = (1_200_000, 420_000);
    let middle = (1_500_000, 760_000);
    let high = (2_000_000, 1_270_000);
    assert!(matches!(ClearanceTables::new(DIGEST, MAINS, IMPULSE, &[low, high], ALTITUDE), Err(ClearanceError::InvalidDataset(Table::F7a))));

    let rows = [low, middle, high];
    let tables = ClearanceTables::new(DIGEST, MAINS, IMPULSE, &rows, ALTITUDE)?;
    for (peak_mv, bracket, distance_nm) in
        [(1_350_000, [low.0, middle.0], 590_000), (middle.0, [middle.0; 2], middle.1), (1_750_000, [middle.0, high.0], 1_015_000)]
    {
        let out = tables.derive(ClearanceInput { impulse: ImpulseBasis::RequiredMv(800_000), governing_peak_mv: peak_mv, ..basic() })?;
        assert_eq!(out.impulse_clearance_nm, 200_000);
        assert_eq!(out.peak_rows_mv, bracket);
        assert_eq!(out.required_clearance_nm, distance_nm);
    }
    Ok(())
}

#[test]
fn frequency_limit_accepts_30_khz_and_rejects_one_hz_above() -> Result<(), ClearanceError> {
    let tables = tables()?;
    let input = basic();
    let out = tables.derive(ClearanceInput { frequency_hz: 30_000, ..input })?;
    assert_eq!(out, tables.derive(input)?);
    assert_eq!(out.required_clearance_nm, 3_000_000);
    assert_eq!(tables.derive(ClearanceInput { frequency_hz: 30_001, ..input }), Err(ClearanceError::UnsupportedFrequency));
    Ok(())
}

#[test]
fn missing_or_uncovered_inputs_have_no_distance() -> Result<(), ClearanceError> {
    let tables = tables()?;
    for (input, expected) in [
        (ClearanceInput { pollution_degree: PollutionDegree::Four, ..basic() }, ClearanceError::UnsupportedPollutionDegree),
        (ClearanceInput { governing_peak_mv: 0, ..basic() }, ClearanceError::MissingVoltage),
        (ClearanceInput { governing_peak_mv: 6_000_001, ..basic() }, ClearanceError::OutOfTable(Table::F7a)),
        (ClearanceInput { altitude_m: 3_001, ..basic() }, ClearanceError::OutOfTable(Table::A2)),
        (ClearanceInput { impulse: ImpulseBasis::RequiredMv(12_000_001), ..basic() }, ClearanceError::OutOfTable(Table::F2)),
        (
            ClearanceInput { impulse: ImpulseBasis::RequiredMv(12_000_000), insulation: Insulation::Reinforced, ..basic() },
            ClearanceError::NoHigherPreferredImpulse,
        ),
        (ClearanceInput { impulse: ImpulseBasis::RequiredMv(u32::MAX), insulation: Insulation::Reinforced, ..basic() }, ClearanceError::Overflow),
    ] {
        assert_eq!(tables.derive(input), Err(expected));
    }
    Ok(())
}

#[test]
fn invalid_table_order_and_decreasing_values_are_rejected() {
    for rows in [
        &[][..],
        &[(500_000, 40_000), (500_000, 40_000)],
        &[(500_000, 40_000), (550_000, 50_000)],
        &[(500_000, 40_000), (600_000, 39_999)],
        &[(500_000, 0)],
        &[(50_000_000, 100_000_000), (60_000_000, 110_000_000)],
    ] {
        assert!(matches!(ClearanceTables::new(DIGEST, MAINS, IMPULSE, rows, ALTITUDE), Err(ClearanceError::InvalidDataset(Table::F7a))));
    }
    assert!(matches!(
        ClearanceTables::new(DIGEST, MAINS, &[(330_000, [20; 3]), (800_000, [19; 3])], PEAK, ALTITUDE),
        Err(ClearanceError::InvalidDataset(Table::F2))
    ));
}
