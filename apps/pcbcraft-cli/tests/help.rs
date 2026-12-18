//! `pcbcraft-cli --help` and `-h` report usage on stdout and succeed, while unrecognized
//! arguments keep usage on stderr with status 2. These run the built executable so the
//! observable stream and exit status are what a terminal would see.
#![allow(clippy::unwrap_used)]

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::SystemTime,
};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).args(args).output().unwrap()
}

/// Build a diff invocation so tests can set its working directory without changing their own.
fn diff_command(args: &[&OsStr]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"));
    command.arg("diff").args(args);
    command
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// Both help aliases print the usage they are listed in, to stdout, with a success status
/// and nothing on stderr. It states the oldest readable split entry point. Returning
/// immediately means help starts no server, opens no project and waits on no input.
#[test]
fn help_aliases_print_usage_to_stdout_and_succeed() {
    for flag in ["--help", "-h"] {
        let output = run(&[flag]);
        assert!(output.status.success(), "{flag}: {:?}", output.status);
        assert_eq!(output.status.code(), Some(0), "{flag}");
        let stdout = text(&output.stdout);
        assert!(stdout.starts_with("Usage: pcbcraft-cli"), "{flag}: {stdout}");
        assert!(stdout.contains("--help") && stdout.contains("-h"), "{flag}: {stdout}");
        assert!(
            stdout.trim_end().ends_with(
                "The oldest split project entry-point format this build opens is pcbcraft-project/5, in project folders and .pc packages."
            ),
            "{flag}: {stdout}"
        );
        assert!(output.stderr.is_empty(), "{flag}: {}", text(&output.stderr));
    }
}

/// Unknown arguments stay an error: usage on stderr, nothing on stdout, status 2.
#[test]
fn unknown_arguments_keep_usage_on_stderr_and_status_two() {
    for args in [
        &["nonsense"][..],
        &["mcp", "--bogus"][..],
        &["--help", "extra"][..],
        &["convert", "only-source"][..],
        &["diff", "only-old"][..],
        &["diff", "OLD", "--bogus"][..],
        &["diff", "a", "b", "--json", "--json"][..],
        &["diff", "a", "b", "c"][..],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(text(&output.stderr).starts_with("Usage: pcbcraft-cli"), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {}", text(&output.stdout));
    }
}

/// Every file below `folder` with its size and modification time, in path order.
fn listing(folder: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
    let mut files = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let metadata = entry.metadata().unwrap();
            if metadata.is_dir() {
                pending.push(entry.path());
            } else {
                files.push((entry.path(), metadata.len(), metadata.modified().unwrap()));
            }
        }
    }
    files.sort();
    files
}

/// A saved project folder (including `.` and `..`) matches its own project file and `.pc`
/// package. With `--json` in any position, the same empty report is JSON. The inputs stay
/// unchanged: no lock, recovery or other file appears. A missing input names its side, and
/// different projects are refused without printing a report.
#[test]
fn diff_reports_saved_versions_and_writes_nothing() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let folder = examples.join("dual-led");
    let project = folder.join("project.json");
    let packed = examples.join("dual-led.pc");
    let other = examples.join("sensor-node");
    let json = OsStr::new("--json");
    let before = listing(&folder);

    for (directory, operand) in [(folder.clone(), "."), (folder.join("sheets"), ".."), (folder.clone(), "sheets/..")] {
        let plain = diff_command(&[project.as_os_str(), OsStr::new(operand)]).current_dir(directory).output().unwrap();
        assert!(plain.status.success(), "{operand}: {}", text(&plain.stderr));
        assert_eq!(text(&plain.stdout), "No differences.\n");
        assert!(plain.stderr.is_empty());
    }
    for args in [
        [folder.as_os_str(), project.as_os_str(), json],
        [folder.as_os_str(), json, project.as_os_str()],
        [json, folder.as_os_str(), project.as_os_str()],
        [packed.as_os_str(), folder.as_os_str(), json],
    ] {
        let output = diff_command(&args).output().unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        assert_eq!(
            text(&output.stdout),
            "{\"format\":\"pcbcraft-schematic-diff/1\",\"parts\":[],\"ambiguous\":[],\"possible_divergence\":false,\"connections\":[],\"net_ties\":[]}\n"
        );
    }
    assert_eq!(listing(&folder), before);

    let missing = folder.join("missing-diff-input.pc");
    for (old, new, side) in [(&missing, &project, "OLD"), (&project, &missing, "NEW")] {
        let failure = diff_command(&[old.as_os_str(), new.as_os_str()]).output().unwrap();
        assert_eq!(failure.status.code(), Some(1));
        assert!(failure.stdout.is_empty());
        assert!(text(&failure.stderr).contains(&format!("could not open {side}")), "{}", text(&failure.stderr));
    }

    let different = diff_command(&[folder.as_os_str(), other.as_os_str()]).output().unwrap();
    assert_eq!(different.status.code(), Some(1));
    assert!(different.stdout.is_empty());
    assert!(text(&different.stderr).contains("not versions of the same project"), "{}", text(&different.stderr));
}

/// Save a project snapshot to a fresh folder or `.pc` destination.
fn save_project(project: std::sync::Arc<pcbcraft_engine::Project>, destination: &Path) {
    let encoding = pcbcraft_storage::conversion::encoding_for(destination);
    pcbcraft_storage::conversion::create(project, destination, encoding).unwrap();
}

/// Apply an ordinary editing command against the session's current revision.
fn apply_edit(session: &mut pcbcraft_engine::Session, command: &str, mut params: serde_json::Value) {
    params["expected_revision"] = serde_json::json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Normal edits report changed and added rows through `pcbcraft-cli diff`, and divergent
/// copies that assign the same component ID to different parts report an ambiguous match with
/// both candidates and the reason, without touching the saved folders.
#[test]
fn diff_reports_part_edits_and_divergent_same_id_ambiguity() {
    use pcbcraft_engine::{PLACE_SYMBOL, SET_SYMBOL_FIELDS, Session};
    use serde_json::{Value, json};

    let temp = tempfile::tempdir().unwrap();
    let old_dir = temp.path().join("old");
    let edited_dir = temp.path().join("edited");
    let left_dir = temp.path().join("left");
    let right_dir = temp.path().join("right");

    let mut base = Session::default();
    base.apply("project.new", &json!({"name":"CliDiff","create_board":false})).unwrap();
    apply_edit(&mut base, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let root = base.snapshot().unwrap();
    save_project(root, &old_dir);

    // Normal edit: change the resistor's value and add a capacitor.
    let mut edited = Session::default();
    edited.open_snapshot(pcbcraft_storage::preview(&old_dir).unwrap());
    let resistor = edited.project().unwrap().components().next().unwrap().clone();
    let symbol = edited.project().unwrap().symbols()[0].id();
    apply_edit(&mut edited, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":resistor.reference(),"value":"47k"}));
    apply_edit(&mut edited, PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":5_080_000,"y_nm":0}));
    save_project(edited.snapshot().unwrap(), &edited_dir);

    let before_old = listing(&old_dir);
    let before_edited = listing(&edited_dir);
    let text_out = diff_command(&[old_dir.as_os_str(), edited_dir.as_os_str()]).output().unwrap();
    assert!(text_out.status.success(), "{}", text(&text_out.stderr));
    assert!(text_out.stderr.is_empty());
    let report = text(&text_out.stdout);
    assert!(report.contains("Changed") && report.contains("Value:") && report.contains("-> 47k"), "{report}");
    assert!(report.contains("Added"), "{report}");

    let json_out = diff_command(&[old_dir.as_os_str(), edited_dir.as_os_str(), OsStr::new("--json")]).output().unwrap();
    assert!(json_out.status.success(), "{}", text(&json_out.stderr));
    let parsed: Value = serde_json::from_str(text(&json_out.stdout)).unwrap();
    assert_eq!(parsed["format"], "pcbcraft-schematic-diff/1");
    assert_eq!(parsed["parts"].as_array().unwrap().len(), 2);
    assert_eq!(parsed["parts"][0]["kind"], "changed");
    assert_eq!(parsed["parts"][0]["property"], "value");
    assert_eq!(parsed["parts"][0]["new"], "47k");
    assert_eq!(parsed["parts"][1]["kind"], "added");
    assert_eq!(listing(&old_dir), before_old);
    assert_eq!(listing(&edited_dir), before_edited);

    // Divergent copies that assign the same component ID to different parts.
    let mut left = Session::default();
    left.open_snapshot(pcbcraft_storage::preview(&old_dir).unwrap());
    apply_edit(&mut left, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":5_080_000,"y_nm":0}));
    save_project(left.snapshot().unwrap(), &left_dir);

    let mut right = Session::default();
    right.open_snapshot(pcbcraft_storage::preview(&old_dir).unwrap());
    apply_edit(&mut right, PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":5_080_000,"y_nm":0}));
    apply_edit(&mut right, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":resistor.reference(),"value":"47k"}));
    save_project(right.snapshot().unwrap(), &right_dir);

    let amb_text = diff_command(&[left_dir.as_os_str(), right_dir.as_os_str()]).output().unwrap();
    assert!(amb_text.status.success(), "{}", text(&amb_text.stderr));
    let amb_report = text(&amb_text.stdout);
    assert!(amb_report.starts_with("Changed") && amb_report.contains("\nAmbiguous matches:\nAmbiguous"), "{amb_report}");
    assert!(amb_report.contains("same component ID, but both reference and symbol differ"), "{amb_report}");

    let amb_json = diff_command(&[left_dir.as_os_str(), right_dir.as_os_str(), OsStr::new("--json")]).output().unwrap();
    assert!(amb_json.status.success(), "{}", text(&amb_json.stderr));
    let amb_parsed: Value = serde_json::from_str(text(&amb_json.stdout)).unwrap();
    assert_eq!(amb_parsed["parts"].as_array().unwrap().len(), 1);
    assert_eq!(amb_parsed["parts"][0]["kind"], "changed");
    assert_eq!(amb_parsed["ambiguous"].as_array().unwrap().len(), 1);
    let pair = &amb_parsed["ambiguous"][0];
    assert_eq!(pair["kind"], "ambiguous");
    assert_eq!(pair["reason"], "same component ID, but both reference and symbol differ");
    assert!(pair["old"]["symbol"].as_str().unwrap().contains("/resistor@"));
    assert!(pair["new"]["symbol"].as_str().unwrap().contains("/capacitor@"));
}

/// Project/5 did not save allocation watermarks. Reusing the last wire ID for a new
/// resistor gives reciprocal typed gaps, but must not turn an ordinary rename into ambiguity.
#[test]
fn diff_ignores_watermarks_synthesized_when_opening_legacy_files() {
    use serde_json::{Value, json};

    let old = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/app/tests/fixtures/split/two-resistors");
    let temp = tempfile::tempdir().unwrap();
    let new = temp.path();
    for (source, _, _) in listing(&old) {
        let target = new.join(source.strip_prefix(&old).unwrap());
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(source, target).unwrap();
    }
    let entry = new.join("project.json");
    let mut project: Value = serde_json::from_slice(&std::fs::read(&entry).unwrap()).unwrap();
    assert_eq!(project["format"], "pcbcraft-project/5");
    let sheet_path = new.join(project["sheets"][0]["file"].as_str().unwrap());
    let mut sheet: Value = serde_json::from_slice(&std::fs::read(&sheet_path).unwrap()).unwrap();
    assert_eq!(sheet["wires"][0]["id"], 4);
    sheet["wires"] = json!([]);
    let symbol = json!({"id":4,"component":4,"unit":"main","x_nm":50800000,"y_nm":0,"rotation":0});
    sheet["symbols"].as_array_mut().unwrap().push(symbol);
    let mut added = project["components"][0].clone();
    added["id"] = json!(4);
    project["components"][0]["reference_number"] = json!(3);
    project["components"][0]["reference"] = json!("R3");
    project["components"].as_array_mut().unwrap().push(added);
    std::fs::write(entry, serde_json::to_vec(&project).unwrap()).unwrap();
    std::fs::write(sheet_path, serde_json::to_vec(&sheet).unwrap()).unwrap();

    let output = diff_command(&[old.as_os_str(), new.as_os_str(), OsStr::new("--json")]).output().unwrap();
    assert!(output.status.success(), "{}", text(&output.stderr));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["possible_divergence"], false);
    assert_eq!(report["ambiguous"], json!([]));
    assert_eq!(report["parts"][0]["kind"], "changed");
    assert_eq!(report["parts"][0]["property"], "reference");
    assert_eq!(report["parts"][0]["new"], "R3");
    assert_eq!(report["parts"][1]["kind"], "added");
}

/// 257 components gaining 64 optional fields each exceed the shared 16,384-row limit.
#[test]
fn diff_refuses_oversized_reports_without_partial_output() {
    use pcbcraft_engine::{PLACE_SYMBOL, Session};
    use serde_json::{Value, json};

    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    let new = temp.path().join("new");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"LargeDiff","create_board":false})).unwrap();
    for i in 0..257 {
        apply_edit(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":(i%20)*5_080_000,"y_nm":(i/20)*5_080_000}));
    }
    save_project(session.snapshot().unwrap(), &old);
    save_project(session.snapshot().unwrap(), &new);
    let path = new.join("project.json");
    let mut entry: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut fields = json!({});
    for i in 1..=64 {
        fields[format!("00000000-0000-4000-8000-{i:012}")] = json!({"name":format!("Field {i}"),"value":"x"});
    }
    let metadata = json!({"fields":fields,"attributes":{"do_not_populate":false,"exclude_from_bom":false,
        "exclude_from_board":false,"exclude_from_simulation":false,"exclude_from_position_files":false}});
    for component in entry["components"].as_array_mut().unwrap() {
        component["metadata"] = metadata.clone();
    }
    std::fs::write(path, serde_json::to_vec(&entry).unwrap()).unwrap();
    for json in [false, true] {
        let mut command = diff_command(&[old.as_os_str(), new.as_os_str()]);
        if json {
            command.arg("--json");
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(text(&output.stderr).contains("16,384 entries"), "{}", text(&output.stderr));
    }
}

/// The help text an alias prints is the same usage an error reports.
#[test]
fn help_matches_the_error_usage() {
    let help = run(&["--help"]);
    let error = run(&["nonsense"]);
    let diff_error = run(&["diff", "only-old"]);
    assert_eq!(help.stdout, error.stderr);
    assert_eq!(help.stdout, diff_error.stderr);
}
