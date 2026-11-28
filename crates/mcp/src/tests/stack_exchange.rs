//! Original command-generated interchange data through the actual MCP and live adapter paths.
use super::{body, call};
use crate::{Headless, Server};
use pcbcraft_engine::{EXPORT_STACKUP_IPC2581, INITIALIZE_BOARD_SETUP, PREVIEW_STACKUP_IPC2581, SET_BOARD_SETUP, Session};
use serde_json::{Value, json};

/// Author a six-layer synthetic source through ordinary catalog commands, not project-file edits.
fn fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":6,"expected_revision":session.revision()})).unwrap();
    let mut setup = json!(session.project().unwrap().board_setup().unwrap());
    let material = pcbcraft_engine::board::materials::Material::new("Synthetic laminate".into()).unwrap();
    let reference = material.reference();
    let mut material = json!(material);
    material["dielectric"] = json!([{"dk_millionths":4_200_001,"df_millionths":15_001,"frequency_hz":1_000_000_000_u64,"basis":"typical","source":{"document":"Synthetic report"}}]);
    material["tg"] = json!([{"temperature_milli_c":170_001,"method":"dsc","basis":"measured","source":{"document":"Synthetic report"}}]);
    setup["materials"] = json!([material]);
    for (index, stratum) in setup["stackup"]["strata"].as_array_mut().unwrap().iter_mut().enumerate() {
        stratum["thickness_nm"] = json!(if index % 2 == 0 { 35_001 } else { 200_003 });
        stratum["thickness_tolerance_nm"] = json!(100);
        if index % 2 == 0 {
            stratum["base_copper"] = json!({"weight_milli_oz":1001});
        } else {
            stratum["construction"] = json!({"kind":"core","material":reference});
        }
    }
    setup["stackup"]["finished_thickness_nm"] = json!(1_210_021);
    setup["stackup"]["finished_thickness_tolerance_nm"] = json!(100_001);
    session.apply(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":session.revision()})).unwrap();
    session
}

/// JSON-RPC tools retain XML and transient property reports with inspection suppressed; a
/// subsequent normal Apply is one authored step, and Undo restores the complete original project.
#[test]
fn stack_exchange_tools_keep_transient_reports_and_share_apply_undo() {
    let session = fixture();
    let snapshot = session.snapshot().unwrap();
    let board = snapshot.board_target().unwrap().board;
    let material = snapshot.board_setup().unwrap().materials()[0].reference();
    let identity = format!("material-{}-r{}", material.id, material.revision);
    let mut server = Server::new(Box::new(Headless::with_project(snapshot.clone())));
    let before = body(&call(&mut server, "inspect_project", json!({})));
    let revision = before["revision"].as_u64().unwrap();
    for command in [EXPORT_STACKUP_IPC2581, PREVIEW_STACKUP_IPC2581] {
        let description = call(&mut server, "describe_command", json!({"command":command}));
        assert_ne!(description["isError"], true, "{description}");
    }
    let output = call(
        &mut server,
        "execute",
        json!({"command":EXPORT_STACKUP_IPC2581,"params":{"board":board,"timestamp":"2026-01-01T00:00:00Z","expected_revision":revision},"inspect":false}),
    );
    assert_ne!(output["isError"], true, "{output}");
    let exported = body(&output);
    assert_eq!(exported["revision"], revision);
    assert!(exported.get("project").is_none());
    let xml = exported["ipc2581"]["xml"].as_str().unwrap();
    let own = call(
        &mut server,
        "execute",
        json!({"command":PREVIEW_STACKUP_IPC2581,"params":{"board":board,"xml":xml,"expected_revision":revision},"inspect":false}),
    );
    assert_ne!(own["isError"], true, "{own}");
    let own = body(&own);
    assert_eq!(own["setup"], json!(snapshot.board_setup().unwrap()));
    assert_eq!(own["reported_properties"], json!([]));
    let external = xml.replace(&identity, "external-material");
    let request = json!({"command":PREVIEW_STACKUP_IPC2581,"params":{"board":board,"xml":external,"expected_revision":revision},"inspect":false});
    let output = call(&mut server, "execute", request.clone());
    assert_ne!(output["isError"], true, "{output}");
    let reviewed = body(&output);
    assert!(reviewed.get("project").is_none());
    assert_eq!(reviewed["reported_properties"].as_array().unwrap().len(), 3);
    assert!(reviewed["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("reported, not stored")));
    assert_eq!(body(&call(&mut server, "inspect_project", json!({}))), before);

    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut live = Session::default();
        live.open_snapshot(snapshot.clone());
        let mut editor = OpenEditor(live);
        let response = crate::live::call_editor(&mut editor, &json!({"method":"engine.execute","params":request})).unwrap();
        assert_eq!(response["setup"]["stackup"]["strata"].as_array().unwrap().len(), 11);
        assert_eq!(response["reported_properties"], reviewed["reported_properties"]);
        assert_eq!(response["warnings"], reviewed["warnings"]);
        assert_ne!(response["board_setup_preview"]["plan_token"], reviewed["board_setup_preview"]["plan_token"]);
        assert_eq!(editor.0.revision(), revision);
        assert!(std::sync::Arc::ptr_eq(&snapshot, &editor.0.snapshot().unwrap()));
    }

    let applied = call(
        &mut server,
        "execute",
        json!({"command":SET_BOARD_SETUP,"params":{"board":board,"setup":reviewed["setup"],"plan_token":reviewed["board_setup_preview"]["plan_token"],"expected_revision":revision}}),
    );
    assert_ne!(applied["isError"], true, "{applied}");
    let applied = body(&applied);
    assert_eq!(applied["revision"], revision + 1);
    let setup: pcbcraft_engine::board::setup::BoardSetup = serde_json::from_value(applied["project"]["board"]["setup"].clone()).unwrap();
    let added = setup.materials().iter().find(|m| m.id != snapshot.board_setup().unwrap().materials()[0].id).unwrap();
    assert!(added.dielectric.is_empty());
    assert!(added.tg.is_empty());
    let undone = call(&mut server, "execute", json!({"command":"edit.undo","params":{}}));
    assert_ne!(undone["isError"], true, "{undone}");
    assert_eq!(body(&undone)["project"], before["project"]);
}

/// The ordinary fixture fits an exact framed limit; one byte less must leave the old token valid.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_stack_review_checks_complete_frame_before_replacing_authority() {
    use crate::live::{call_editor, call_editor_with_reply_limit, success_reply};
    use pcbcraft_engine::CANCEL_BOARD_SETUP_PREVIEW;

    let mut session = fixture();
    let revision = session.revision();
    let exported = session.execute(EXPORT_STACKUP_IPC2581, &json!({"timestamp":"2026-01-01T00:00:00Z"})).unwrap();
    let mut editor = OpenEditor(session);
    let request = json!({"method":"engine.execute","params":{"command":PREVIEW_STACKUP_IPC2581,"params":{"xml":exported["ipc2581"]["xml"],"expected_revision":revision},"inspect":false}});
    let first = call_editor(&mut editor, &request).unwrap();
    let size = serde_json::to_vec(&success_reply(&request, first)).unwrap().len();
    let exact = call_editor_with_reply_limit(&mut editor, &request, size).unwrap();
    let token = exact["board_setup_preview"]["plan_token"].clone();
    assert!(serde_json::to_vec(&exact).unwrap().len() < size - 1);
    let refusal = call_editor_with_reply_limit(&mut editor, &request, size - 1).unwrap_err();
    assert!(refusal.message().contains("live reply byte limit"));
    assert_eq!(editor.0.revision(), revision);
    editor.0.execute(CANCEL_BOARD_SETUP_PREVIEW, &json!({"plan_token":token})).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
struct OpenEditor(Session);
#[cfg(not(target_arch = "wasm32"))]
impl crate::live::Editor for OpenEditor {
    /// Use the editor-owned project session rather than a second mutation path.
    fn session(&mut self) -> &mut Session {
        &mut self.0
    }
    /// This test host has no modal interaction.
    fn refusal(&self, _: &str) -> Option<String> {
        None
    }
    /// Exchange uses no presentation commands.
    fn window_commands(&self) -> Vec<Value> {
        vec![]
    }
    /// General inspection is suppressed for these focused queries.
    fn inspect(&self) -> Value {
        json!({})
    }
    /// Unrelated window operations cannot mutate this host.
    fn run_window_command(&mut self, _: &str, _: &Value) -> Result<(), crate::Failure> {
        Err(crate::Failure::new(pcbcraft_engine::error_codes::ErrorCode::Unavailable, "not a window command"))
    }
}
