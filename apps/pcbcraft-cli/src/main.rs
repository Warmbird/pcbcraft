//! PCBCraft without a window. `pcbcraft-cli mcp` serves MCP on stdin and stdout, and
//! `pcbcraft-cli compare` compares netlists without an editor.

use std::{ffi::OsString, path::Path, process::ExitCode, sync::Arc};

use pcbcraft_engine::{
    Project, SessionScope,
    netlist::{
        Netlist,
        compare::{Detail, Input, MAX_INPUTS, MAX_TEXT_BYTES, MIN_INPUTS, compare_inputs},
    },
    persistence::OLDEST_READABLE_PROJECT_FORMAT,
};
use pcbcraft_mcp::{
    Backend, Headless, Server,
    live::{Remote, TOKEN_ENV},
};

const USAGE: &str = "Usage: pcbcraft-cli mcp [--read-only] [--project FILE_OR_FOLDER]
       pcbcraft-cli mcp --connect PORT [--token-file FILE] [--wait SECONDS]
       pcbcraft-cli mcp --connection-file FILE [--wait SECONDS]
                        Serve MCP on stdin and stdout. --read-only applies only to headless sessions.
                        --connect reads the editor's credential from
                        --token-file, or else from PCBCRAFT_CONTROL_TOKEN.
                        --connection-file reads the port and credential from a desktop startup file.
       pcbcraft-cli convert SOURCE DESTINATION
                        Convert a previous split project to a new destination. A .pc destination
                        creates a ZIP package; other names create a new project folder.
       pcbcraft-cli import-kicad SOURCE DESTINATION
                        Import a KiCad project, root schematic or standalone board as a new project at
                        DESTINATION, a .pc package or a new folder, and list what was left out.
       pcbcraft-cli import-kicad --board BOARD SCHEMATIC DESTINATION
                        Also import footprints, routed copper, and the outline from the matching .kicad_pcb file.
       pcbcraft-cli compare [--full] INPUT INPUT [INPUT...]
                        Compare 2 to 8 netlist files or saved projects with the first and print
                        the report as JSON. A folder, a .pc file or a project.json file is a
                        saved project. --full, anywhere in the list, lists every net and
                        terminal. Exits 0 when every input is identical to the first, 1 when
                        any differs, even only in a note such as a renamed net, 2 when an input
                        is refused.
       pcbcraft-cli --help, -h
                        Print this usage information.
       pcbcraft-cli --version";

/// Include the oldest readable split format wherever usage is printed.
fn usage() -> String {
    format!(
        "{USAGE}\n\nThe oldest split project entry-point format this build opens is {OLDEST_READABLE_PROJECT_FORMAT}, in project folders and .pc packages."
    )
}

/// Dispatch the CLI and report file or server errors on stderr.
fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [command, source, destination] if command == "convert" => {
            let destination = Path::new(destination);
            let encoding = pcbcraft_storage::conversion::encoding_for(destination);
            pcbcraft_storage::conversion::convert(Path::new(source), destination, encoding).map(|()| {
                println!("Converted project written to {}", destination.display());
            })
        }
        [command, source, destination] if command == "import-kicad" => import_kicad(Path::new(source), None, Path::new(destination)),
        [command, flag, board, source, destination] if command == "import-kicad" && flag == "--board" => {
            import_kicad(Path::new(source), Some(Path::new(board)), Path::new(destination))
        }
        [command, inputs @ ..] if command == "compare" => return compare(inputs),
        [command, flag, target, options @ ..] if command == "mcp" && (flag == "--connect" || flag == "--connection-file") => {
            let explicit_port = flag == "--connect";
            match connect_options(options, explicit_port) {
                Some((token_file, wait)) => {
                    let remote = if explicit_port { connect_editor(target, token_file) } else { Remote::from_connection_file(Path::new(target)) };
                    remote.and_then(|remote| serve(Box::new(if let Some(seconds) = wait { remote.with_wait(seconds) } else { remote })))
                }
                None => Err(format!("unrecognized {} options\n{}", flag.to_string_lossy(), usage())),
            }
        }
        [command, options @ ..] if command == "mcp" => {
            let Some((scope, path)) = headless_options(options) else {
                eprintln!("{}", usage());
                return ExitCode::from(2);
            };
            let project = path.map(|path| load_project(path, scope)).transpose();
            project.and_then(|project| serve(Box::new(Headless::with_scope(scope, project))))
        }
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        [flag] if flag == "--version" => {
            println!("pcbcraft-cli {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pcbcraft-cli: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Import a KiCad schematic file through the shared engine command and write the result as a
/// new project; what the import left out is printed. Nothing is written when the file is
/// refused, too large or the destination is taken.
fn import_kicad(source: &Path, board: Option<&Path>, destination: &Path) -> Result<(), String> {
    let imported = pcbcraft_storage::kicad::import_project(source, board)?;
    pcbcraft_storage::conversion::create(imported.project, destination, pcbcraft_storage::conversion::encoding_for(destination))?;
    println!("Imported project written to {}", destination.display());
    for (note, count) in imported.report.notes() {
        println!("  left out or changed: {note} ({count}×)");
    }
    Ok(())
}

/// Read headless options in either order, refusing duplicates and all live-only options.
fn headless_options(mut options: &[OsString]) -> Option<(SessionScope, Option<&Path>)> {
    let (mut scope, mut path) = (SessionScope::Edit, None);
    while let Some((flag, rest)) = options.split_first() {
        match (flag, rest) {
            (flag, _) if flag == "--read-only" && scope == SessionScope::Edit => {
                scope = SessionScope::ReadOnly;
                options = rest;
            }
            (flag, [project, tail @ ..]) if flag == "--project" && path.is_none() => {
                path = Some(Path::new(project));
                options = tail;
            }
            _ => return None,
        }
    }
    Some((scope, path))
}

/// Validate a bounded native project before serving it. Read-only startup must not recover an
/// interrupted folder save or create a writer lock; ask the owner to open such a folder first.
fn load_project(path: &Path, scope: SessionScope) -> Result<std::sync::Arc<pcbcraft_engine::Project>, String> {
    let project = match scope {
        SessionScope::ReadOnly => pcbcraft_storage::preview(path),
        SessionScope::Edit => pcbcraft_storage::open(path),
    };
    project.map_err(|error| format!("could not open {}: {error}", path.display()))
}

/// One `compare` input as read: a netlist file, or the position of a saved project.
enum Loaded {
    Netlist(Box<Netlist>),
    Project(usize),
}

/// Read one comparison input. A folder, a `.pc` package or a file named `project.json` is a
/// saved project, opened read-only into `projects`; any other file is a netlist export, read
/// up to one byte past the size limit and refused before parsing if it exceeds that limit.
fn load_input(path: &Path, projects: &mut Vec<(Arc<Project>, String)>) -> Result<Loaded, String> {
    let saved = path.is_dir()
        || path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pc"))
        || path.file_name().is_some_and(|name| name == "project.json");
    if saved {
        let project = pcbcraft_storage::preview(path).map_err(|error| format!("could not open {}: {error}", path.display()))?;
        projects.push((project, path.display().to_string()));
        return Ok(Loaded::Project(projects.len() - 1));
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|source| source.take(MAX_TEXT_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(format!("{} is larger than the 8 MiB netlist limit", path.display()));
    }
    let text = std::str::from_utf8(&bytes).map_err(|error| format!("could not read {}: {error}", path.display()))?;
    Netlist::parse(text).map(|netlist| Loaded::Netlist(Box::new(netlist))).map_err(|error| format!("{}: {error}", path.display()))
}

/// Compare the netlist files or saved projects in `args` with the first and print the report on
/// stdout. `--full` may appear anywhere in `args`. Returns 0 when every input is identical to
/// the first, 1 on any difference (even just a note), and 2 when an input is refused (reason on stderr).
fn compare(args: &[OsString]) -> ExitCode {
    let detail = if args.iter().any(|arg| arg == "--full") { Detail::Full } else { Detail::Summary };
    let paths: Vec<&OsString> = args.iter().filter(|arg| *arg != "--full").collect();
    if !(MIN_INPUTS..=MAX_INPUTS).contains(&paths.len()) {
        eprintln!("pcbcraft-cli: a comparison reads {MIN_INPUTS} to {MAX_INPUTS} inputs, not {}", paths.len());
        return ExitCode::from(2);
    }
    let mut projects = Vec::new();
    let report = paths.iter().map(|path| load_input(Path::new(path), &mut projects)).collect::<Result<Vec<_>, _>>().and_then(|loaded| {
        let inputs = loaded
            .into_iter()
            .map(|input| match input {
                Loaded::Netlist(netlist) => Ok(Input::Document(netlist)),
                Loaded::Project(index) => {
                    let (project, name) = projects.get(index).ok_or("a saved project was not kept")?;
                    Ok(Input::Project { project, name })
                }
            })
            .collect::<Result<Vec<_>, String>>()?;
        compare_inputs(inputs, detail).map_err(|error| error.to_string())
    });
    match report {
        Ok(report) => {
            println!("{report}");
            if report["identical"] == true { ExitCode::SUCCESS } else { ExitCode::from(1) }
        }
        Err(error) => {
            eprintln!("pcbcraft-cli: {error}");
            ExitCode::from(2)
        }
    }
}

/// Both live modes accept a reply timeout. Only the explicit port mode takes a
/// separate token file.
fn connect_options(options: &[OsString], explicit_port: bool) -> Option<(Option<&Path>, Option<u64>)> {
    let (mut token_file, mut wait) = (None, None);
    for pair in options.chunks(2) {
        match pair {
            [flag, path] if flag == "--token-file" && explicit_port && token_file.is_none() => token_file = Some(Path::new(path)),
            [flag, seconds] if flag == "--wait" && wait.is_none() => wait = Some(seconds.to_str()?.trim().parse().ok()?),
            _ => return None,
        }
    }
    Some((token_file, wait))
}

/// Read the explicitly selected port and the credential: from the token file the editor wrote
/// (its in-app chat), or else from the environment the person's MCP client sets.
fn connect_editor(port: &std::ffi::OsStr, token_file: Option<&Path>) -> Result<Remote, String> {
    let port = port.to_str().and_then(|port| port.parse().ok()).ok_or("--connect requires a local port number")?;
    match token_file {
        Some(path) => Remote::from_token_file(port, path),
        None => {
            let token = std::env::var(TOKEN_ENV).map_err(|_| format!("Set {TOKEN_ENV} from the editor's Local MCP configuration"))?;
            Remote::new(port, &token)
        }
    }
}

/// Serve the selected backend on stdio.
fn serve(backend: Box<dyn Backend>) -> Result<(), String> {
    Server::new(backend).serve(std::io::stdin().lock(), std::io::stdout().lock()).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    /// A headless scope and project may be given in either order but not repeated or mixed
    /// with live options. The default headless scope remains editable.
    #[test]
    fn headless_options_keep_read_only_separate_from_live_connections() {
        assert_eq!(headless_options(&[]), Some((SessionScope::Edit, None)));
        for flags in [["--read-only", "--project", "example.pc"], ["--project", "example.pc", "--read-only"]] {
            assert_eq!(headless_options(&options(&flags)), Some((SessionScope::ReadOnly, Some(Path::new("example.pc")))));
        }
        assert_eq!(headless_options(&options(&["--project", "--review.pc"])), Some((SessionScope::Edit, Some(Path::new("--review.pc")))));
        for bad in [&["--read-only", "--read-only"][..], &["--project"], &["--project", "x", "--project", "y"], &["--read-only", "--connect", "10"]] {
            assert_eq!(headless_options(&options(bad)), None, "{bad:?}");
        }
        assert_eq!(connect_options(&options(&["--read-only"]), true), None);
        assert_eq!(headless_options(&options(&["--connection-file", "editor.json"])), None);
    }

    /// Connect takes a token file and a wait once each.
    #[test]
    fn connect_takes_a_token_file_and_a_wait_once_each() {
        assert_eq!(connect_options(&[], true), Some((None, None)));
        let given = options(&["--token-file", "/run/a.token", "--wait", "600"]);
        assert_eq!(connect_options(&given, true), Some((Some(Path::new("/run/a.token")), Some(600))));
        let reversed = options(&["--wait", "30", "--token-file", "b"]);
        assert_eq!(connect_options(&reversed, true), Some((Some(Path::new("b")), Some(30))));
        for bad in [&["--token-file"][..], &["--wait", "soon"], &["--wait", "1", "--wait", "2"], &["--token", "abc"], &["--token-file", "a", "extra"]]
        {
            assert_eq!(connect_options(&options(bad), true), None, "{bad:?}");
        }
    }

    #[test]
    fn connection_file_mode_accepts_only_the_reply_timeout() {
        assert_eq!(connect_options(&options(&["--wait", "30"]), false), Some((None, Some(30))));
        for flags in [["--token-file", "another.token"], ["--connection-file", "another.json"], ["--connect", "12345"]] {
            assert_eq!(connect_options(&options(&flags), false), None);
        }
    }
}
