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
