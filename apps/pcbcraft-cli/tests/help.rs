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

/// Run `pcbcraft-cli diff` with the given arguments.
fn diff(args: &[&OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).arg("diff").args(args).output().unwrap()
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

/// Comparing a saved project folder with its own project file finds nothing, as text by default
/// and as JSON with `--json` in either position. The inputs are left exactly as they were: no
/// lock, recovery or other file appears. A missing input names its side and prints no report.
#[test]
fn diff_reports_saved_versions_and_writes_nothing() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-led");
    let project = folder.join("project.json");
    let json = OsStr::new("--json");
    let before = listing(&folder);

    let plain = diff(&[folder.as_os_str(), project.as_os_str()]);
    assert!(plain.status.success(), "{}", text(&plain.stderr));
    assert_eq!(text(&plain.stdout), "No part differences.\n");
    assert!(plain.stderr.is_empty());
    for args in [[folder.as_os_str(), project.as_os_str(), json], [json, folder.as_os_str(), project.as_os_str()]] {
        let output = diff(&args);
        assert!(output.status.success(), "{}", text(&output.stderr));
        assert_eq!(text(&output.stdout), "{\"format\":\"pcbcraft-schematic-diff/1\",\"parts\":[]}\n");
    }
    assert_eq!(listing(&folder), before);

    let missing = folder.join("missing-diff-input.pc");
    for (old, new, side) in [(&missing, &project, "OLD"), (&project, &missing, "NEW")] {
        let failure = diff(&[old.as_os_str(), new.as_os_str()]);
        assert_eq!(failure.status.code(), Some(1));
        assert!(failure.stdout.is_empty());
        assert!(text(&failure.stderr).contains(&format!("could not open {side}")), "{}", text(&failure.stderr));
    }
}

/// The help text an alias prints is the same usage an error reports.
#[test]
fn help_matches_the_error_usage() {
    let help = run(&["--help"]);
    let error = run(&["nonsense"]);
    assert_eq!(help.stdout, error.stderr);
}
