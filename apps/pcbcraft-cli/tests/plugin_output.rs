//! Run the CLI with a private working directory without changing the test process's cwd.
#![cfg(feature = "plugins")]

use pcbcraft_engine::Session;
use pcbcraft_engine::persistence::{ENTRY_POINT, Encoding};
use std::path::PathBuf;
use std::process::Command;

#[test]
fn plugin_output_checks_bare_names_against_the_working_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("project");
    let mut session = Session::default();
    session.apply("project.new", &serde_json::json!({})).unwrap();
    pcbcraft_storage::conversion::create(session.snapshot().unwrap(), &folder, Encoding::Folder).unwrap();

    let package = std::env::var_os("PCBCRAFT_RUST_PROOF")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/plugins"))
        .join("read-sheet")
        .canonicalize()
        .unwrap();
    let cli = env!("CARGO_BIN_EXE_pcbcraft-cli");
    let inspected = Command::new(cli).arg("plugin.inspect").arg(&package).output().unwrap();
    assert!(inspected.status.success(), "{inspected:?}");
    let info: serde_json::Value = serde_json::from_slice(&inspected.stdout).unwrap();
    let approval = info["approval"].as_str().unwrap();
    let run = |cwd: &std::path::Path, source: &std::path::Path| {
        Command::new(cli)
            .current_dir(cwd)
            .arg("plugin.run")
            .arg(source)
            .arg(&package)
            .args(["--approval", approval, "--entry", "inspect-sheet", "--output", "copy.pc"])
            .output()
            .unwrap()
    };
    for source in [&folder, &folder.join(ENTRY_POINT)] {
        for cwd in [&folder, &folder.join("sheets")] {
            let refused = run(cwd, source);
            assert!(!refused.status.success());
            assert!(String::from_utf8_lossy(&refused.stderr).contains("inside the opened project folder"), "{refused:?}");
            assert!(!cwd.join("copy.pc").exists());
            pcbcraft_storage::open(source).unwrap();
        }
    }
    let saved = run(&root, &folder);
    assert!(saved.status.success(), "{saved:?}");
    pcbcraft_storage::open(&root.join("copy.pc")).unwrap();
}

#[test]
fn plugin_run_cli_emits_typed_json_error_on_changed_package_without_creating_output() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("project");
    let mut session = Session::default();
    session.apply("project.new", &serde_json::json!({})).unwrap();
    pcbcraft_storage::conversion::create(session.snapshot().unwrap(), &folder, Encoding::Folder).unwrap();

    let src_pkg = std::env::var_os("PCBCRAFT_RUST_PROOF")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/plugins"))
        .join("two-edits");
    let pkg = root.join("two-edits");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::copy(src_pkg.join("manifest.json"), pkg.join("manifest.json")).unwrap();
    std::fs::copy(src_pkg.join("plugin.wasm"), pkg.join("plugin.wasm")).unwrap();

    let cli = env!("CARGO_BIN_EXE_pcbcraft-cli");
    let inspected = Command::new(cli).arg("plugin.inspect").arg(&pkg).output().unwrap();
    assert!(inspected.status.success(), "{inspected:?}");
    let info: serde_json::Value = serde_json::from_slice(&inspected.stdout).unwrap();
    let approval = info["approval"].as_str().unwrap();

    // Mutate the package after inspection so the approval hash is stale.
    let mut wasm = std::fs::read(pkg.join("plugin.wasm")).unwrap();
    wasm.push(0);
    std::fs::write(pkg.join("plugin.wasm"), &wasm).unwrap();

    let output_copy = root.join("should-not-be-created.pc");
    let failed = Command::new(cli)
        .arg("plugin.run")
        .arg(&folder)
        .arg(&pkg)
        .args(["--approval", approval, "--entry", "rename-and-place", "--output", output_copy.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(!output_copy.exists());
    let stderr = String::from_utf8_lossy(&failed.stderr);
    let json_text = stderr.trim().strip_prefix("pcbcraft-cli: ").unwrap_or(stderr.trim());
    let err: serde_json::Value = serde_json::from_str(json_text).unwrap_or_else(|e| panic!("expected JSON error on stderr, got `{stderr}`: {e}"));
    assert_eq!(err["code"], "invalid_params", "{err}");
    assert_eq!(err["details"]["kind"], "invalid_input", "{err}");
    assert_eq!(err["details"]["field"], "approval", "{err}");
}

#[test]
fn plugin_run_cli_emits_typed_json_error_on_exhausted_budget_without_creating_output() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("project");
    let mut session = Session::default();
    session.apply("project.new", &serde_json::json!({})).unwrap();
    pcbcraft_storage::conversion::create(session.snapshot().unwrap(), &folder, Encoding::Folder).unwrap();

    let src_pkg = std::env::var_os("PCBCRAFT_RUST_PROOF")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/plugins"))
        .join("two-edits");
    let pkg = root.join("two-edits-budget");
    std::fs::create_dir_all(&pkg).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(src_pkg.join("manifest.json")).unwrap()).unwrap();
    manifest["id"] = serde_json::json!("two-edits-budget");
    manifest["runtime"]["limits"]["host_calls"] = serde_json::json!(1);
    std::fs::write(pkg.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
    std::fs::copy(src_pkg.join("plugin.wasm"), pkg.join("plugin.wasm")).unwrap();

    let cli = env!("CARGO_BIN_EXE_pcbcraft-cli");
    let inspected = Command::new(cli).arg("plugin.inspect").arg(&pkg).output().unwrap();
    assert!(inspected.status.success(), "{inspected:?}");
    let info: serde_json::Value = serde_json::from_slice(&inspected.stdout).unwrap();
    let approval = info["approval"].as_str().unwrap();

    let output_copy = root.join("should-not-be-created-budget.pc");
    let failed = Command::new(cli)
        .arg("plugin.run")
        .arg(&folder)
        .arg(&pkg)
        .args(["--approval", approval, "--entry", "rename-and-place", "--output", output_copy.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(!output_copy.exists());
    let stderr = String::from_utf8_lossy(&failed.stderr);
    let json_text = stderr.trim().strip_prefix("pcbcraft-cli: ").unwrap_or(stderr.trim());
    let err: serde_json::Value = serde_json::from_str(json_text).unwrap_or_else(|e| panic!("expected JSON error on stderr, got `{stderr}`: {e}"));
    assert_eq!(err["code"], "cap_exceeded", "{err}");
    assert_eq!(err["details"]["kind"], "exhausted", "{err}");
    assert_eq!(err["details"]["limit"], "host_calls", "{err}");
}
