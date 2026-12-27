//! CLI synchronous and MCP tests for `plugin.inspect` and `plugin.run` (#100 PR D).
use super::*;

fn fixture_dir(name: &str) -> PathBuf {
    std::env::var_os("PCBCRAFT_RUST_PROOF")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/plugins"))
        .join(name)
}

fn create_saved_project(dir: &Path) -> PathBuf {
    let mut session = pcbcraft_engine::Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let project_path = dir.join("sample-project");
    pcbcraft_storage::conversion::create(session.snapshot().unwrap(), &project_path, Encoding::Folder).unwrap();
    project_path
}

#[test]
fn cli_plugin_inspect_and_run_read_two_edits_and_reopen_without_package() {
    let temp = tempfile::tempdir().unwrap();
    let project_path = create_saved_project(temp.path());

    // 1. Read fixture via CLI.
    let read_dir = fixture_dir("read-sheet");
    let read_info = inspect_plugin_package(&read_dir).unwrap();
    assert_eq!(read_info["manifest"]["id"], "read-sheet");
    let read_approval = read_info["approval"].as_str().unwrap().to_owned();
    let read_out = run_plugin_package(
        &project_path,
        &read_dir,
        PluginRunOptions {
            approval: read_approval,
            entry: "inspect-sheet".to_owned(),
            params: json!({}),
            output: None,
            scope: SessionScope::ReadOnly,
        },
    )
    .unwrap();
    assert_eq!(read_out["changed"], false);
    assert!(read_out["run_usage"]["fuel_consumed"].as_u64().unwrap() > 0);

    // 2. Copy two-edits package to a disposable directory, inspect, run, save output, then delete package.
    let disposable_pkg = temp.path().join("disposable").join("two-edits");
    std::fs::create_dir_all(&disposable_pkg).unwrap();
    std::fs::copy(fixture_dir("two-edits").join("manifest.json"), disposable_pkg.join("manifest.json")).unwrap();
    std::fs::copy(fixture_dir("two-edits").join("plugin.wasm"), disposable_pkg.join("plugin.wasm")).unwrap();

    let edit_info = inspect_plugin_package(&disposable_pkg).unwrap();
    let edit_approval = edit_info["approval"].as_str().unwrap().to_owned();
    let output_project = temp.path().join("edited-project");
    let edit_out = run_plugin_package(
        &project_path,
        &disposable_pkg,
        PluginRunOptions {
            approval: edit_approval.clone(),
            entry: "rename-and-place".to_owned(),
            params: json!({}),
            output: Some(output_project.clone()),
            scope: SessionScope::Edit,
        },
    )
    .unwrap();
    assert_eq!(edit_out["changed"], true);
    assert_eq!(edit_out["result"], json!({"renamed": "Plugin Renamed", "placed": "resistor"}));

    // Delete the plugin package completely and reopen the saved project: nothing breaks!
    std::fs::remove_dir_all(&disposable_pkg).unwrap();
    let reopened = load_project(&output_project, SessionScope::ReadOnly).unwrap();
    assert_eq!(reopened.project.name, "Plugin Renamed");
    assert_eq!(reopened.project.symbols().len(), 1);

    // Running again without the package fails cleanly because a run requires the package again.
    let rerun = run_plugin_package(
        &output_project,
        &disposable_pkg,
        PluginRunOptions {
            approval: edit_approval,
            entry: "rename-and-place".to_owned(),
            params: json!({}),
            output: None,
            scope: SessionScope::Edit,
        },
    );
    assert!(rerun.is_err());
}

#[test]
fn cli_plugin_output_cannot_pollute_the_opened_project_folder() {
    let temp = tempfile::tempdir().unwrap();
    let folder = create_saved_project(temp.path());
    let package = fixture_dir("read-sheet");
    let info = inspect_plugin_package(&package).unwrap();
    let output = folder.join("sheets/copy.pc");
    for source in [folder.clone(), folder.join(ENTRY_POINT)] {
        let err = run_plugin_package(
            &source,
            &package,
            PluginRunOptions {
                approval: info["approval"].as_str().unwrap().to_owned(),
                entry: "inspect-sheet".to_owned(),
                params: json!({}),
                output: Some(output.clone()),
                scope: SessionScope::Edit,
            },
        )
        .unwrap_err();
        assert!(err.message().contains("inside the opened project folder"), "{err:?}");
        assert!(!output.exists());
        load_project(&source, SessionScope::ReadOnly).unwrap();
    }
}

#[test]
fn cli_plugin_run_rejects_stale_hash_and_read_only_edits() {
    let temp = tempfile::tempdir().unwrap();
    let project_path = create_saved_project(temp.path());
    let edit_dir = fixture_dir("two-edits");
    let edit_info = inspect_plugin_package(&edit_dir).unwrap();
    let approval = edit_info["approval"].as_str().unwrap().to_owned();

    // Wrong approval hash refuses and does not create output.
    let bad_output = temp.path().join("should-not-exist");
    let err = run_plugin_package(
        &project_path,
        &edit_dir,
        PluginRunOptions {
            approval: "0".repeat(64),
            entry: "rename-and-place".to_owned(),
            params: json!({}),
            output: Some(bad_output.clone()),
            scope: SessionScope::Edit,
        },
    )
    .unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams.as_str());
    assert_eq!(err.details()["kind"], "invalid_input", "{err:?}");
    assert_eq!(err.details()["field"], "approval", "{err:?}");
    assert!(!bad_output.exists());

    // Read-only scope refuses an editing plugin with typed runtime details.
    let ro_err = run_plugin_package(
        &project_path,
        &edit_dir,
        PluginRunOptions { approval, entry: "rename-and-place".to_owned(), params: json!({}), output: None, scope: SessionScope::ReadOnly },
    )
    .unwrap_err();
    assert_eq!(ro_err.details()["kind"], "command_failed", "{ro_err:?}");

    // Option parsing rejects --read-only paired with --output.
    assert!(
        plugin_run_options(&[
            OsString::from("--approval"),
            OsString::from("abc"),
            OsString::from("--entry"),
            OsString::from("run"),
            OsString::from("--read-only"),
            OsString::from("--output"),
            OsString::from("out"),
        ])
        .is_none()
    );
}

#[test]
fn cli_headless_mcp_exposes_and_runs_plugins() {
    let temp = tempfile::tempdir().unwrap();
    let project_path = create_saved_project(temp.path());
    let opened = load_project(&project_path, SessionScope::Edit).unwrap();
    let backend = CliHeadless::new(headless(SessionScope::Edit, Some(&project_path), Some(opened)));
    let mut server = Server::new(Box::new(backend));

    let read_dir = fixture_dir("read-sheet");
    let inspect_reply = server
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "execute",
                "arguments": {"command": "plugin.inspect", "params": {"path": read_dir.display().to_string()}}
            }
        }))
        .unwrap();
    assert_ne!(inspect_reply["result"]["isError"], true, "{inspect_reply}");
    let info: Value = serde_json::from_str(inspect_reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let approval = info["approval"].as_str().unwrap().to_owned();

    let run_reply = server
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "execute",
                "arguments": {
                    "command": "plugin.run",
                    "params": {
                        "path": read_dir.display().to_string(),
                        "approval": approval,
                        "entry": "inspect-sheet",
                        "params": {}
                    }
                }
            }
        }))
        .unwrap();
    assert_ne!(run_reply["result"]["isError"], true, "{run_reply}");
    let run_out: Value = serde_json::from_str(run_reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(run_out["changed"], false);
    assert!(run_out["run_usage"]["fuel_consumed"].as_u64().unwrap() > 0);
}
