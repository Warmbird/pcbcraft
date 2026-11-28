use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Build an original two-layer stack and select its sole synthetic laminate report explicitly.
fn stack(height: i64, thickness: i64, dk: u32) -> TestResult<(Session, ImpedanceRequest)> {
    let mut fixture = base_stack_fixture();
    let material = material_with_reports("Synthetic microstrip laminate", vec![dielectric_report(Some(dk), None, None)]);
    let mat_ref = material.reference();
    let setup = fixture.session.project().and_then(|project| project.board_setup()).ok_or("missing board setup")?;
    let mut value = serde_json::to_value(setup)?;
    value["materials"] = json!([material]);
    value["stackup"]["strata"][0]["thickness_nm"] = json!(thickness);
    value["stackup"]["strata"][1]["thickness_nm"] = json!(height);
    value["stackup"]["strata"][2]["thickness_nm"] = json!(thickness);
    value["stackup"]["strata"][1]["construction"] = json!(Construction::Core { material: Some(mat_ref), glass_construction: None });
    apply_setup(&mut fixture.session, value);
    Ok((fixture.session, forward_request(fixture.top, vec![fixture.bottom], Topology::SurfaceMicrostrip)))
}

/// Evaluate the public command and decode its typed reply.
fn query(session: &mut Session, request: &ImpedanceRequest) -> TestResult<ImpedanceResult> {
    let reply = session.execute(CALCULATE_IMPEDANCE, &serde_json::to_value(request)?)?;
    Ok(serde_json::from_value(reply["impedance"].clone())?)
}

/// Assert that an unsupported result cannot be mistaken for a numeric or qualified estimate.
fn assert_unsupported(result: &ImpedanceResult) {
    assert_eq!(result.status, CalculationStatus::Unsupported, "{result:?}");
    assert_eq!(result.trust, ResultTrust::TargetOnly);
    assert!(result.unverified && result.unsupported_reason.is_some());
    assert_eq!((result.z0_ohm, result.zdiff_ohm, result.width_nm, result.gap_nm), (None, None, None, None));
}

struct SessionState {
    snapshot: Arc<crate::Project>,
    revision: u64,
    undo: Vec<crate::HistoryEntry>,
    redo: Vec<crate::HistoryEntry>,
}

/// Populate both Undo and Redo without changing the active stack, then snapshot all session state.
fn capture_with_redo(session: &mut Session) -> TestResult<SessionState> {
    let setup = session.project().and_then(|project| project.board_setup()).ok_or("missing board setup")?;
    let mut changed = serde_json::to_value(setup)?;
    let height = changed["stackup"]["strata"][1]["thickness_nm"].as_i64().ok_or("missing dielectric thickness")?;
    changed["stackup"]["strata"][1]["thickness_nm"] = json!(height + 1);
    apply_setup(session, changed);
    session.apply("edit.undo", &serde_json::Value::Null)?;
    assert!(!session.undo.is_empty() && !session.redo.is_empty());
    Ok(SessionState {
        snapshot: session.snapshot().ok_or("missing initial snapshot")?,
        revision: session.revision(),
        undo: session.undo.clone(),
        redo: session.redo.clone(),
    })
}

/// Assert that read-only commands kept the exact snapshot allocation, revision and Undo/Redo entries.
fn assert_state_unchanged(session: &Session, before: &SessionState) -> TestResult {
    assert_eq!(session.revision(), before.revision);
    assert!(Arc::ptr_eq(&before.snapshot, &session.snapshot().ok_or("missing final snapshot")?));
    assert_eq!((session.undo.len(), session.redo.len()), (before.undo.len(), before.redo.len()));
    assert!(session.undo.iter().zip(&before.undo).all(|(after, expected)| after.same_entry(expected)));
    assert!(session.redo.iter().zip(&before.redo).all(|(after, expected)| after.same_entry(expected)));
    Ok(())
}

/// Compare 200 points to the independently calculated Decimal table and check monotonicity
/// separately for each of the eight laminate/thickness combinations.
#[test]
fn surface_microstrip_matches_reference_grid_and_is_monotone() -> TestResult {
    let reference = include_str!("fixtures/surface_microstrip_reference.csv");
    let rows: Vec<_> = reference.lines().skip(1).collect();
    assert_eq!(rows.len(), 200);
    for group in rows.chunks_exact(25) {
        let [height, thickness, dk, _, _] = group[0].split(',').collect::<Vec<_>>()[..] else {
            return Err("reference header shape changed".into());
        };
        let (mut session, mut request) = stack(height.parse()?, thickness.parse()?, dk.parse()?)?;
        let mut previous = (0, f64::INFINITY);
        for row in group {
            let columns: Vec<_> = row.split(',').collect();
            let [h, t, d, width, z] = columns.as_slice() else {
                return Err("reference row shape changed".into());
            };
            assert_eq!((*h, *t, *d), (height, thickness, dk));
            let width: i64 = width.parse()?;
            let expected: f64 = z.parse()?;
            request.width_nm = Some(width);
            let result = query(&mut session, &request)?;
            assert_eq!(result.status, CalculationStatus::Ok, "{row}: {result:?}");
            assert_eq!(result.range.in_range, Some(true));
            let z0 = result.z0_ohm.ok_or("missing impedance")?;
            assert!((z0 - expected).abs() <= expected * 1e-9, "{row}: {z0}");
            assert!(width > previous.0 && z0 < previous.1, "{row}: {z0} vs {}", previous.1);
            previous = (width, z0);
        }
    }
    Ok(())
}

/// Anchor the command to the CODATA impedance scale independently of the CSV.
#[test]
fn surface_microstrip_uses_vacuum_impedance_scale() -> TestResult {
    let (mut session, mut request) = stack(200_000, 1, 1_000_000)?;
    let before = capture_with_redo(&mut session)?;

    request.width_nm = Some(200_000);
    let forward = query(&mut session, &request)?;
    assert_eq!(forward.status, CalculationStatus::Ok);
    let z0 = forward.z0_ohm.ok_or("missing forward impedance")?;
    // At Dk = 1 and W/h = 1, the thin-strip expression with f ≈ 6 is
    // (376.730313412 Ω / 2π) × ln(6 + √5) ≈ 126.423861 Ω (2022 CODATA).
    // The 1 nm thickness and f approximation together shift this by <0.002 Ω.
    assert!((z0 - 126.423_861).abs() < 0.002, "actual Z0: {z0}");

    // At minimum width (2,000 nm) the corrected ceiling is ~400.687 Ω,
    // versus ~400.964 Ω with the 60 Ω prefactor. Only the first target fits.
    request.mode = CalculationMode::InverseWidth;
    request.width_nm = None;
    request.target_z0_milliohm = Some(400_680);
    let supported = query(&mut session, &request)?;
    assert_eq!(supported.status, CalculationStatus::Ok);
    assert_eq!(supported.width_nm, Some(2_000));
    request.target_z0_milliohm = Some(400_800);
    let outside = query(&mut session, &request)?;
    assert_unsupported(&outside);
    assert_eq!(outside.range.in_range, Some(false));
    assert_eq!(outside.inputs.target_z0_milliohm, Some(400_800));
    assert_state_unchanged(&session, &before)?;
    Ok(())
}

/// Round-trip widths at varied scales; the command must report the forward Z at the returned
/// whole-nanometer width, not simply echo the requested target. No project edit is allowed.
#[test]
fn surface_microstrip_inverse_round_trips_at_reported_width() -> TestResult {
    let (mut session, mut request) = stack(200_000, 35_000, 4_200_000)?;
    let before = capture_with_redo(&mut session)?;
    for width in [2_400, 15_000, 110_000, 360_000, 1_200_000, 10_000_000] {
        request.width_nm = Some(width);
        let initial = query(&mut session, &request)?.z0_ohm.ok_or("missing forward impedance")?;
        let target_milliohm = (initial * 1000.0).round() as u64;
        let target = target_milliohm as f64 / 1000.0;
        let inverse =
            ImpedanceRequest { mode: CalculationMode::InverseWidth, target_z0_milliohm: Some(target_milliohm), width_nm: None, ..request.clone() };
        let solved = query(&mut session, &inverse)?;
        assert_eq!(solved.status, CalculationStatus::Ok, "{width}: {solved:?}");
        assert!(solved.range.checked);
        assert_eq!(solved.range.in_range, Some(true));
        assert_eq!(solved.inputs.target_z0_milliohm, Some(target_milliohm));
        let z0 = solved.z0_ohm.ok_or("missing solved impedance")?;
        assert!((z0 - target).abs() <= target * 0.001, "{width}: {z0} against {target}");
        request.width_nm = solved.width_nm;
        let forward = query(&mut session, &request)?;
        assert_eq!(forward.z0_ohm, Some(z0));
        assert_eq!(forward.inputs.target_z0_milliohm, None);
    }
    assert_state_unchanged(&session, &before)?;
    Ok(())
}

/// Use a wide stack where the command limit is tighter than either model ratio limit.
#[test]
fn surface_microstrip_inverse_respects_forward_width_ceiling() -> TestResult {
    let (mut session, mut request) = stack(10_000_000, 35_000, 4_200_000)?;
    let before = capture_with_redo(&mut session)?;

    // The last legal forward width is just above 1806 mΩ. One more nanometer
    // is still inside the model's ratios, but the public command refuses it.
    let ceiling = crate::schematic::MAX_CENTER_NM;
    request.width_nm = Some(ceiling);
    let boundary = query(&mut session, &request)?;
    assert_eq!(boundary.status, CalculationStatus::Ok);
    let boundary_z0 = boundary.z0_ohm.ok_or("missing boundary impedance")?;
    assert!(1.806 < boundary_z0 && boundary_z0 < 1.807, "{boundary_z0}");
    request.width_nm = Some(ceiling + 1);
    let params = serde_json::to_value(&request)?;
    assert!(matches!(session.execute(CALCULATE_IMPEDANCE, &params), Err(crate::CommandError::InvalidParams(reason)) if reason.contains("width_nm")));

    let mut inverse = ImpedanceRequest { mode: CalculationMode::InverseWidth, width_nm: None, ..request.clone() };
    for target in [1_800, 1_806] {
        inverse.target_z0_milliohm = Some(target);
        let refused = query(&mut session, &inverse)?;
        assert_unsupported(&refused);
        assert!(refused.range.checked);
        assert_eq!(refused.range.in_range, Some(false));
        assert_eq!(refused.inputs.target_z0_milliohm, Some(target));
    }
    inverse.target_z0_milliohm = Some(1_807);
    let solved = query(&mut session, &inverse)?;
    assert_eq!(solved.status, CalculationStatus::Ok);
    assert_eq!(solved.inputs.target_z0_milliohm, Some(1_807));
    let width = solved.width_nm.ok_or("missing solved width")?;
    assert!(width <= ceiling);
    let z0 = solved.z0_ohm.ok_or("missing solved impedance")?;
    assert!((z0 - 1.807).abs() <= 1.807 * 0.001);
    request.width_nm = Some(width);
    let forward = query(&mut session, &request)?;
    assert_eq!(forward.status, CalculationStatus::Ok);
    assert_eq!(forward.z0_ohm, Some(z0));

    assert_state_unchanged(&session, &before)?;
    Ok(())
}

/// Check inclusive and exclusive limits, including when finite thickness pushes the corrected
/// ratio outside the fit even though the physical ratio passes.
#[test]
fn surface_microstrip_refuses_first_out_of_range_input() -> TestResult {
    let (mut session, mut request) = stack(100_000, 1, 1_000_000)?;
    let before = capture_with_redo(&mut session)?;
    for (width, supported) in [(999, false), (1_000, true), (9_999_995, true), (9_999_996, false), (10_000_001, false)] {
        request.width_nm = Some(width);
        let result = query(&mut session, &request)?;
        assert_eq!(result.range.in_range, Some(supported), "{width}: {result:?}");
        if supported {
            assert_eq!(result.status, CalculationStatus::Ok);
        } else {
            assert_unsupported(&result);
        }
        assert_state_unchanged(&session, &before)?;
    }
    for (t, dk, supported) in [(30_000, 127_999_999, true), (30_001, 127_999_999, false), (30_000, 128_000_000, false)] {
        let (mut session, request) = stack(100_000, t, dk)?;
        let before = capture_with_redo(&mut session)?;
        let result = query(&mut session, &request)?;
        assert_eq!(result.range.in_range, Some(supported), "{t}/{dk}: {result:?}");
        if supported {
            assert_eq!(result.status, CalculationStatus::Ok);
        } else {
            assert_unsupported(&result);
        }
        assert_state_unchanged(&session, &before)?;
    }
    Ok(())
}

/// Reject targets outside the impedance bracket and in-range targets without an integer
/// width close enough to satisfy the numerical convergence criterion.
#[test]
fn surface_microstrip_inverse_refuses_unreachable_targets() -> TestResult {
    let (mut session, request) = stack(4, 1, 4_200_000)?;
    let before = capture_with_redo(&mut session)?;
    let mut inverse = ImpedanceRequest { mode: CalculationMode::InverseWidth, width_nm: None, ..request.clone() };
    for milliohm in [1, 1_000_000, (1_u64 << 53) + 1] {
        inverse.target_z0_milliohm = Some(milliohm);
        let result = query(&mut session, &inverse)?;
        assert_unsupported(&result);
        assert!(result.range.checked);
        assert_eq!(result.range.in_range, Some(false));
        assert_eq!(result.inputs.target_z0_milliohm, Some(milliohm));
        assert!(result.unsupported_reason.is_some_and(|reason| reason.contains("outside")));
        assert_state_unchanged(&session, &before)?;
    }
    let a = query(&mut session, &ImpedanceRequest { width_nm: Some(1), ..request.clone() })?.z0_ohm.ok_or("missing Z at 1 nm")?;
    let b = query(&mut session, &ImpedanceRequest { width_nm: Some(2), ..request })?.z0_ohm.ok_or("missing Z at 2 nm")?;
    let target_milliohm = ((a + b) * 500.0).round() as u64;
    let target = target_milliohm as f64 / 1000.0;
    assert!(b < target && target < a);
    inverse.target_z0_milliohm = Some(target_milliohm);
    let result = query(&mut session, &inverse)?;
    assert_unsupported(&result);
    assert!(result.range.checked);
    assert_eq!(result.range.in_range, Some(true));
    assert_eq!(result.inputs.target_z0_milliohm, Some(target_milliohm));
    assert!(result.unsupported_reason.is_some_and(|reason| reason.contains("0.1%")));
    assert_state_unchanged(&session, &before)?;
    Ok(())
}

/// The topology determines the solver; a caller preference is echoed without changing the result.
#[test]
fn surface_microstrip_keeps_preference_separate_from_solver() -> TestResult {
    let (mut session, mut request) = stack(200_000, 35_000, 4_200_000)?;
    let before = capture_with_redo(&mut session)?;
    let default = query(&mut session, &request)?;
    assert_eq!(default.status, CalculationStatus::Ok);
    assert_eq!(default.trust, ResultTrust::Estimated);
    assert_eq!(default.label, UNVERIFIED_LABEL);
    assert_eq!(default.model, "hammerstad-jensen");
    assert_eq!(default.requested_model, None);
    let accuracy = default.accuracy_stated.as_ref().ok_or("missing accuracy citation")?;
    assert!(accuracy.source.ends_with("doi:10.1109/MWSYM.1980.1124303"));
    assert!(accuracy.page.is_some());
    for preference in ["hammerstad-jensen", "unknown-model"] {
        request.model = Some(preference.to_owned());
        let mut result = query(&mut session, &request)?;
        assert_eq!(result.requested_model.take().as_deref(), Some(preference));
        assert_eq!(result, default);
    }
    request.topology = Topology::EdgeCoupledMicrostrip;
    request.gap_nm = Some(100_000);
    request.model = Some("hammerstad-jensen".to_owned());
    let not_registered = query(&mut session, &request)?;
    assert_unsupported(&not_registered);
    assert_ne!(not_registered.model, "hammerstad-jensen");
    assert_eq!(not_registered.requested_model.as_deref(), Some("hammerstad-jensen"));
    assert!(!not_registered.range.checked && not_registered.accuracy_stated.is_none());
    assert_state_unchanged(&session, &before)?;
    Ok(())
}
