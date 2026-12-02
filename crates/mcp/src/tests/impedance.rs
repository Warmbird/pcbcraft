//! MCP parity tests for read-only `pcb.calculate_impedance` (headless and live editor).

use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, Session, SessionScope,
    board::{
        impedance::{CALCULATE_IMPEDANCE, UNVERIFIED_LABEL},
        materials::{Construction, DielectricReport, Material, ReportBasis, Source},
        setup::Stratum,
    },
};
use serde_json::{Value, json};

use super::{body, call};
use crate::{
    Headless, Server,
    live::{Editor, call_editor},
};

/// Minimal live-editor adapter backed by an in-memory session for MCP parity checks.
struct OpenEditor(Session);
impl Editor for OpenEditor {
    fn session(&mut self) -> &mut Session {
        &mut self.0
    }
    fn refusal(&self, _command: &str) -> Option<String> {
        None
    }
    fn window_commands(&self) -> Vec<Value> {
        vec![]
    }
    fn inspect(&self) -> Value {
        json!({})
    }
    fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
        Err("not a window command".into())
    }
}

/// Headless read-only MCP and live editor MCP return identical unresolved impedance provenance
/// for a stack with missing Dk and leave revision and undo untouched.
#[test]
fn headless_and_live_mcp_expose_matching_impedance_query() {
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"name":"MCP impedance","create_board":true})).unwrap();
    editor.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":editor.revision()})).unwrap();
    let project = editor.project().unwrap();
    let board = project.board_target().unwrap().board;
    let setup = project.board_setup().unwrap();
    let top = match &setup.stackup().strata[0] {
        Stratum::Copper { layer, .. } => *layer,
        _ => panic!("expected top copper stratum"),
    };
    let bottom = match &setup.stackup().strata[2] {
        Stratum::Copper { layer, .. } => *layer,
        _ => panic!("expected bottom copper stratum"),
    };
    let params = json!({
        "board": board,
        "signal_layer": top,
        "reference_layers": [bottom],
        "topology": "surface_microstrip",
        "mode": "forward",
        "width_nm": 300_000,
        "model": "Hammerstad-Jensen 1980",
    });

    let snapshot = editor.snapshot().unwrap();
    let mut direct = Session::with_scope(SessionScope::ReadOnly);
    direct.open_snapshot(snapshot.clone());
    let direct_before = direct.inspect();
    let (direct_rev, direct_root) = (direct.revision(), direct.history_root_revision());
    let expected = direct.execute(CALCULATE_IMPEDANCE, &params).unwrap();
    assert_eq!(direct.inspect(), direct_before);
    assert_eq!((direct.revision(), direct.history_root_revision()), (direct_rev, direct_root));
    assert!(std::sync::Arc::ptr_eq(&snapshot, &direct.snapshot().unwrap()));

    let mut headless = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()))));
    let before = body(&call(&mut headless, "inspect_project", json!({})));
    let result = call(&mut headless, "execute", json!({"command": CALCULATE_IMPEDANCE, "params": params, "inspect": false}));
    assert_ne!(result["isError"], true, "{result}");
    let headless_reply = body(&result);
    assert_eq!(headless_reply, expected);
    assert_eq!(headless_reply["impedance"]["status"], "unresolved");
    assert_eq!(headless_reply["impedance"]["unverified"], true);
    assert_eq!(headless_reply["impedance"]["label"], UNVERIFIED_LABEL);
    assert_eq!(headless_reply["impedance"]["model"], "hammerstad-jensen");
    assert_eq!(headless_reply["impedance"]["requested_model"], "Hammerstad-Jensen 1980");
    assert!(headless_reply["impedance"].get("z0_ohm").is_none());
    assert_eq!(body(&call(&mut headless, "inspect_project", json!({}))), before);

    let mut live_session = Session::default();
    live_session.open_snapshot(snapshot);
    let mut live = OpenEditor(live_session);
    let live_reply = call_editor(
        &mut live,
        &json!({
            "method": "engine.execute",
            "params": {"command": CALCULATE_IMPEDANCE, "params": params, "inspect": false}
        }),
    )
    .unwrap();
    assert_eq!(live_reply, expected);
}

/// Headless and live MCP share the numeric surface solver and leave the snapshot unchanged.
#[test]
fn headless_and_live_mcp_match_numeric_surface_microstrip() -> Result<(), Box<dyn std::error::Error>> {
    assert_numeric_mcp_parity("surface_microstrip", "hammerstad-jensen", 0, &[2], &[(1, 200_000)], 50_000)
}

/// Headless and live MCP agree on a numeric offset estimate and its physical-side provenance.
#[test]
fn headless_and_live_mcp_match_numeric_asymmetric_stripline() -> Result<(), Box<dyn std::error::Error>> {
    assert_numeric_mcp_parity("asymmetric_stripline", "cohn-stripline-half-capacitance", 2, &[4, 0], &[(1, 150_000), (3, 250_000)], 40_000)
}

/// Run both MCP routes against an identical stack, checking the solver and inverse tolerance.
fn assert_numeric_mcp_parity(
    topology: &str,
    expected_model: &str,
    signal_index: usize,
    reference_indices: &[usize],
    gaps: &[(usize, i64)],
    target_milliohm: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Impedance parity fixture","create_board":true}))?;
    let copper_layers = if reference_indices.len() == 1 { 2 } else { 4 };
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":copper_layers,"expected_revision":session.revision()}))?;
    let setup = session.project().and_then(|project| project.board_setup()).ok_or("missing board setup")?;
    let layer_at = |index| match setup.stackup().strata.get(index) {
        Some(Stratum::Copper { layer, .. }) => Ok(*layer),
        _ => Err("expected a copper stratum at the supplied index"),
    };
    let reference_layers = reference_indices.iter().map(|&index| layer_at(index)).collect::<Result<Vec<_>, _>>()?;
    let params = json!({
        "signal_layer": layer_at(signal_index)?, "reference_layers": reference_layers, "topology": topology,
        "mode": "inverse_width", "target_z0_milliohm": target_milliohm, "selector": {"report_index": 0},
        "model": "caller preference"
    });
    let mut value = serde_json::to_value(setup)?;
    let mut material = Material::new("Synthetic dielectric".to_owned())?;
    material.dielectric.push(DielectricReport {
        dk_millionths: Some(4_200_000),
        df_millionths: None,
        frequency_hz: None,
        method: None,
        basis: ReportBasis::Typical,
        value_kind: None,
        axis: None,
        temperature_milli_c: None,
        glass_construction: None,
        resin_content_ppm: None,
        specimen_thickness_nm: None,
        source: Source { document: "Synthetic fixture".to_owned(), revision: None, locator: None },
    });
    let reference = material.reference();
    value["materials"] = json!([material]);
    value["stackup"]["strata"][signal_index]["thickness_nm"] = json!(35_000);
    for &(index, thickness) in gaps {
        value["stackup"]["strata"][index]["thickness_nm"] = json!(thickness);
        value["stackup"]["strata"][index]["construction"] = json!(Construction::Core { material: Some(reference), glass_construction: None });
    }
    session.apply(SET_BOARD_SETUP, &json!({"setup":value,"expected_revision":session.revision()}))?;
    let snapshot = session.snapshot().ok_or("missing snapshot before calculation")?;
    let live_before = session.inspect();
    let (live_rev, live_root) = (session.revision(), session.history_root_revision());
    let history = (session.undo.len(), session.redo.len());
    let mut live = OpenEditor(session);
    let args = json!({"command":CALCULATE_IMPEDANCE,"params":params,"inspect":false});
    let live_reply = call_editor(&mut live, &json!({"method":"engine.execute","params":args}))?;
    assert_eq!(live.0.inspect(), live_before);
    assert_eq!((live.0.revision(), live.0.history_root_revision()), (live_rev, live_root));
    assert_eq!((live.0.undo.len(), live.0.redo.len()), history);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &live.0.snapshot().ok_or("missing snapshot after calculation")?));
    let mut headless = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, Some(snapshot))));
    let headless_before = body(&call(&mut headless, "inspect_project", json!({})));
    let result = call(&mut headless, "execute", args);
    assert_ne!(result["isError"], true, "{result}");
    let headless_reply = body(&result);
    assert_eq!(body(&call(&mut headless, "inspect_project", json!({}))), headless_before);
    // A new headless session and the edited live session have different revision counters.
    assert_eq!(headless_reply["impedance"], live_reply["impedance"]);
    let estimate = &headless_reply["impedance"];
    assert_eq!(estimate["status"], "ok");
    assert_eq!(estimate["label"], UNVERIFIED_LABEL);
    assert_eq!(estimate["model"], expected_model);
    assert_eq!(estimate["requested_model"], "caller preference");
    assert_eq!(estimate["inputs"]["target_z0_milliohm"].as_u64(), Some(target_milliohm));
    let inputs = estimate["inputs"]["dielectric_gaps"].as_array().ok_or("missing dielectric gap provenance")?;
    assert_eq!(inputs.len(), gaps.len());
    for (input, &(_, thickness)) in inputs.iter().zip(gaps) {
        assert_eq!(input["thickness_nm"].as_i64(), Some(thickness));
    }
    assert!(estimate["width_nm"].as_i64().is_some_and(|width| width > 0));
    let target = target_milliohm as f64 / 1_000.0;
    assert!(estimate["z0_ohm"].as_f64().is_some_and(|z| (z - target).abs() <= target * 0.001));
    Ok(())
}
