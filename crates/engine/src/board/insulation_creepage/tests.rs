use super::*;
use crate::board::spacing_tables::FORMAT;
use serde_json::json;

fn dataset() -> LoadedSpacingTableSet {
    LoadedSpacingTableSet::load_str(
        &json!({
            "format": FORMAT,
            "metadata": {"id":"fiction", "standard":"SYNTHETIC", "edition":"demo", "table_version":1, "synthetic":true,
                "max_frequency_hz": 937, "source":{"document":"Invented interpolation fixture"}},
            "creepage":[
                {"rms_v":147,"pollution_degree":"PD2","surface":"printed_wiring","creepage_nm":1309,"provenance":{"clause":"demo","row_ref":"b"}},
                {"rms_v":47,"pollution_degree":"PD2","surface":"printed_wiring","creepage_nm":308,"provenance":{"clause":"demo","row_ref":"a"}},
                {"rms_v":97,"pollution_degree":"PD2","surface":"other","material_group":"I","creepage_nm":1777,
                 "provenance":{"clause":"demo","row_ref":"c"}}]
        })
        .to_string(),
    )
    .unwrap()
}

fn basic() -> CreepageInput {
    CreepageInput {
        working_rms_mv: 97_000,
        frequency_hz: 937,
        pollution_degree: PollutionDegree::Two,
        surface: SurfaceKind::PrintedWiring,
        material_group: None,
        insulation: InsulationType::Basic,
        reinforcement_ppm: None,
        required_clearance_nm: 411,
    }
}

#[test]
fn interpolates_only_matching_rows_and_rounds_up() -> Result<(), CreepageError> {
    let data = dataset();
    let result = derive(Some(&data), basic())?;
    assert_eq!(result.required_creepage_nm, 809);
    assert_eq!(result.rows.map(|row| row.row_ref.as_str()), ["a", "b"]);
    assert!(result.synthetic);
    assert_eq!(result.dataset_sha256, data.checksum_sha256());
    for (working_rms_mv, nm, source) in [(1, 308, "a"), (47_000, 308, "a"), (147_000, 1309, "b")] {
        let result = derive(Some(&data), CreepageInput { working_rms_mv, ..basic() })?;
        assert_eq!(result.rows.map(|row| row.row_ref.as_str()), [source; 2]);
        assert_eq!(result.interpolated_nm, nm);
        assert_eq!(result.required_creepage_nm, nm.max(411));
    }
    let input = CreepageInput { working_rms_mv: 47_001, ..basic() };
    assert_eq!(derive(Some(&data), input)?.interpolated_nm, 309);
    let reinforced = CreepageInput { insulation: InsulationType::Reinforced, reinforcement_ppm: Some(1_100_001), ..basic() };
    assert_eq!(derive(Some(&data), reinforced)?.required_creepage_nm, 890);
    Ok(())
}

#[test]
fn refuses_missing_inputs_and_uncovered_series() -> Result<(), CreepageError> {
    let data = dataset();
    let size = |input| derive(Some(&data), input);
    assert_eq!(derive(None, basic()), Err(CreepageError::NotSupplied));
    let other = CreepageInput { surface: SurfaceKind::Other, ..basic() };
    assert_eq!(size(other), Err(CreepageError::MissingMaterialGroup));
    assert_eq!(size(CreepageInput { material_group: Some(MaterialGroup::One), ..other })?.required_creepage_nm, 1777);
    assert_eq!(size(CreepageInput { material_group: Some(MaterialGroup::Two), ..other }), Err(CreepageError::OutOfTable));
    assert_eq!(size(CreepageInput { working_rms_mv: 147_001, ..basic() }), Err(CreepageError::OutOfTable));
    assert_eq!(size(CreepageInput { working_rms_mv: 0, ..basic() }), Err(CreepageError::MissingVoltage));
    assert_eq!(size(CreepageInput { frequency_hz: 938, ..basic() }), Err(CreepageError::UnsupportedFrequency));
    assert_eq!(size(CreepageInput { required_clearance_nm: 0, ..basic() }), Err(CreepageError::InvalidClearance));
    assert_eq!(size(CreepageInput { insulation: InsulationType::Double, ..basic() }), Err(CreepageError::UnresolvedDoubleInsulation));
    assert_eq!(size(CreepageInput { insulation: InsulationType::Reinforced, ..basic() }), Err(CreepageError::InvalidReinforcement));
    Ok(())
}
