use super::*;
use crate::board::spacing_tables::FORMAT;
use serde_json::json;

// Invented rows and project settings, unrelated to any standard.
fn dataset() -> LoadedSpacingTableSet {
    LoadedSpacingTableSet::load_str(
        &json!({
            "format": FORMAT,
            "metadata": {"id":"demo", "standard":"SYNTHETIC", "edition":"demo", "table_version":1, "synthetic":true,
                "max_frequency_hz": 731, "reference_altitude_m": 321, "source":{"document":"Invented for arithmetic tests"}},
            "rated_impulse":[{"max_line_to_neutral_rms_v":97,"overvoltage_category":"III","rated_impulse_v":271,
                "provenance":{"clause":"demo","row_ref":"m"}}],
            "impulse_clearance":[
                {"rated_impulse_v":271,"field_condition":"inhomogeneous","pollution_degree":"PD2","clearance_nm":973,
                 "provenance":{"clause":"demo","row_ref":"i"}},
                {"rated_impulse_v":379,"field_condition":"inhomogeneous","pollution_degree":"PD2","clearance_nm":1331,
                 "provenance":{"clause":"demo","row_ref":"j"}},
                {"rated_impulse_v":271,"field_condition":"inhomogeneous","pollution_degree":"PD2","surface":"printed_wiring","clearance_nm":811,
                 "provenance":{"clause":"demo","row_ref":"p"}}],
            "steady_state_clearance":[
                {"peak_v":71,"field_condition":"inhomogeneous","clearance_nm":301,"provenance":{"clause":"demo","row_ref":"lo"}},
                {"peak_v":171,"field_condition":"inhomogeneous","clearance_nm":2302,"provenance":{"clause":"demo","row_ref":"hi"}}],
            "altitude_factors":[{"altitude_m":523,"factor_ppm":1100123,"provenance":{"clause":"demo","row_ref":"a"}}]
        })
        .to_string(),
    )
    .unwrap()
}

fn basic() -> ClearanceInput<'static> {
    ClearanceInput {
        impulse: ImpulseBasis::Mains { line_to_neutral_mv: 97_000, category: OvervoltageCategory::Three },
        governing_peak_mv: 71_000,
        frequency_hz: 731,
        altitude_m: 321,
        pollution_degree: PollutionDegree::Two,
        surface: SurfaceKind::Other,
        insulation: InsulationType::Basic,
        reinforcement: None,
    }
}

#[test]
fn stored_pair_supplies_clearance_vocabulary() -> Result<(), ClearanceError> {
    let pair: crate::creepage::InsulationRequirement = serde_json::from_value(json!({
        "class_a": "00000000-0000-0000-0000-000000000001",
        "class_b": "00000000-0000-0000-0000-000000000002",
        "insulation": "supplementary", "pollution_degree": 2, "overvoltage_category": "III"
    }))
    .unwrap();
    let input = ClearanceInput {
        impulse: ImpulseBasis::Mains { line_to_neutral_mv: 97_000, category: pair.overvoltage_category.unwrap() },
        pollution_degree: pair.pollution_degree.unwrap().into(),
        insulation: pair.insulation,
        ..basic()
    };
    let data = dataset();
    assert_eq!(derive(Some(&data), input)?.required_clearance_nm, 973);
    let double = ClearanceInput { insulation: InsulationType::Double, ..input };
    assert_eq!(derive(Some(&data), double), Err(ClearanceError::UnresolvedDoubleInsulation));
    let reinforced = ClearanceInput { insulation: InsulationType::Reinforced, ..input };
    assert_eq!(derive(Some(&data), reinforced), Err(ClearanceError::InvalidReinforcement));
    Ok(())
}

#[test]
fn names_source_rows_and_rounds_up_before_altitude() -> Result<(), ClearanceError> {
    let data = dataset();
    let out = derive(Some(&data), basic())?;
    assert_eq!(out.method, ClearanceDerivation::METHOD);
    assert_eq!(out.coverage, "One pair, inhomogeneous field, supplied rows only; no geometry, creepage or compliance check");
    assert!(out.synthetic);
    assert_eq!(out.dataset_sha256, data.checksum_sha256());
    assert_eq!(out.mains_row.unwrap().row_ref, "m");
    assert_eq!(out.impulse_row.row_ref, "i");
    assert_eq!(out.peak_rows[0], out.peak_rows[1]);
    assert_eq!(out.required_clearance_nm, 973);
    assert_eq!(out.altitude_row, None);
    let high = derive(Some(&data), ClearanceInput { governing_peak_mv: 121_000, altitude_m: 322, ..basic() })?;
    assert_eq!(high.peak_rows.map(|p| p.row_ref.as_str()), ["lo", "hi"]);
    assert_eq!(high.peak_clearance_nm, 1302);
    assert_eq!(high.altitude_row.unwrap().row_ref, "a");
    assert_eq!(high.required_clearance_nm, 1433);
    Ok(())
}

#[test]
fn functional_pair_and_surface_series_do_not_fall_back() -> Result<(), ClearanceError> {
    let data = dataset();
    let input = ClearanceInput { insulation: InsulationType::Functional, surface: SurfaceKind::PrintedWiring, ..basic() };
    assert_eq!(derive(Some(&data), input), Err(ClearanceError::FunctionalRequiresPairImpulse));
    let out = derive(Some(&data), ClearanceInput { impulse: ImpulseBasis::RequiredMv(271_000), ..input })?;
    assert_eq!(out.mains_row, None);
    assert_eq!(out.impulse_row.row_ref, "p");
    assert_eq!(out.required_clearance_nm, 811);
    let between = ClearanceInput { impulse: ImpulseBasis::RequiredMv(271_001), ..input };
    assert_eq!(derive(Some(&data), between), Err(ClearanceError::OutOfTable(TableKind::ImpulseClearance)));
    assert_eq!(derive(Some(&data), ClearanceInput { surface: SurfaceKind::Other, ..between })?.required_clearance_nm, 1331);
    Ok(())
}

#[test]
fn reinforcement_uses_project_series_or_rounded_up_multiplier() -> Result<(), ClearanceError> {
    let data = dataset();
    let input = ClearanceInput {
        insulation: InsulationType::Reinforced,
        reinforcement: Some(Reinforcement { preferred_mv: &[271_000, 361_000], multiplier_ppm: 1_250_001 }),
        ..basic()
    };
    let inconsistent = ClearanceInput { insulation: InsulationType::Basic, ..input };
    assert_eq!(derive(Some(&data), inconsistent), Err(ClearanceError::InvalidReinforcement));
    let out = derive(Some(&data), input)?;
    assert_eq!(out.required_impulse_mv, 361_000);
    assert_eq!(out.required_peak_mv, 88_751);
    let with = |v| derive(Some(&data), ClearanceInput { impulse: ImpulseBasis::RequiredMv(v), ..input });
    assert_eq!(with(272_000)?.required_impulse_mv, 340_001);
    assert_eq!(with(361_000), Err(ClearanceError::NoHigherPreferredImpulse));
    assert_eq!(with(u64::MAX), Err(ClearanceError::Overflow));
    Ok(())
}

#[test]
fn missing_and_out_of_range_are_not_clearances() {
    assert_eq!(derive(None, basic()), Err(ClearanceError::NotSupplied));
    let data = dataset();
    for (input, error) in [
        (ClearanceInput { governing_peak_mv: 0, ..basic() }, ClearanceError::MissingVoltage),
        (ClearanceInput { impulse: ImpulseBasis::RequiredMv(0), ..basic() }, ClearanceError::MissingVoltage),
        (ClearanceInput { governing_peak_mv: 171_001, ..basic() }, ClearanceError::OutOfTable(TableKind::SteadyStateClearance)),
        (ClearanceInput { altitude_m: 524, ..basic() }, ClearanceError::OutOfTable(TableKind::AltitudeFactors)),
        (ClearanceInput { frequency_hz: 732, ..basic() }, ClearanceError::UnsupportedFrequency),
        (ClearanceInput { pollution_degree: PollutionDegree::Four, ..basic() }, ClearanceError::UnsupportedPollutionDegree),
    ] {
        assert_eq!(derive(Some(&data), input), Err(error));
    }
}
