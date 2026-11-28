//! `pcbcraft-cli compare` runs a netlist comparison without an editor. These run the built
//! executable so the exit status and streams are what a script would see.

use std::{
    ffi::OsStr,
    fs,
    path::PathBuf,
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

struct Scratch(PathBuf);

impl Drop for Scratch {
    /// Remove this test's private directory, including after an assertion failure.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Create a private test directory without depending on platform-specific file APIs.
fn scratch() -> std::io::Result<Scratch> {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).map_err(std::io::Error::other)?.as_nanos();
    let dir = std::env::temp_dir().join(format!("pcbcraft-compare-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir)?;
    Ok(Scratch(dir))
}

/// A hand-written schematic netlist with U1.3 joined to R1.1, or to R1.2 when `moved`.
fn netlist(moved: bool) -> String {
    let part = |id: &str, reference: &str, terminals: &[&str]| {
        let terminals: Vec<String> = terminals.iter().map(|n| format!(r#"{{"terminal":"{n}","name":null,"electrical_type":"passive"}}"#)).collect();
        format!(
            r#"{{"id":"{id}","kind":"part","reference":"{reference}","value":"","definition":{{"library":"test","id":"{reference}","revision":1}},"units":[],"terminals":[{}]}}"#,
            terminals.join(",")
        )
    };
    let (first, second) = if moved { ("", r#",{"part":"component-1","terminal":"3"}"#) } else { (r#",{"part":"component-1","terminal":"3"}"#, "") };
    format!(
        r#"{{"format":"pcbcraft-netlist/1","project":{{"id":"00000000-0000-4000-8000-000000000099","name":"Compare"}},"basis":"schematic","components":[{},{}],"nets":[{{"id":"00000000-0000-4000-8000-000000000001","name":"N1","names":["N1"],"terminals":[{{"part":"component-1","terminal":"1"}},{{"part":"component-2","terminal":"1"}}{first}]}},{{"id":"00000000-0000-4000-8000-000000000002","name":"N2","names":["N2"],"terminals":[{{"part":"component-1","terminal":"2"}},{{"part":"component-2","terminal":"2"}}{second}]}}],"unconnected":[]}}"#,
        part("component-1", "U1", &["1", "2", "3"]),
        part("component-2", "R1", &["1", "2"]),
    )
}

/// Run `pcbcraft-cli compare` with `args`.
fn compare<P: AsRef<OsStr>>(args: &[P]) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).arg("compare").args(args).output()
}

/// The byte limit is inclusive; one extra byte is refused without printing a report.
#[test]
fn cli_compare_enforces_netlist_byte_limit() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;

    let dir = scratch()?;
    let reference = dir.0.join("reference.json");
    let at_limit = dir.0.join("at-limit.json");
    let text = netlist(false);
    fs::write(&reference, &text)?;
    let mut padded = text.into_bytes();
    padded.resize(pcbcraft_engine::netlist::compare::MAX_TEXT_BYTES, b' ');
    fs::write(&at_limit, padded)?;

    let output = compare(&[&reference, &at_limit])?;
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    fs::OpenOptions::new().append(true).open(&at_limit)?.write_all(b" ")?;
    let output = compare(&[&reference, &at_limit])?;
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8(output.stderr)?.contains("larger than the 8 MiB netlist limit"));
    Ok(())
}

/// Identical inputs exit 0, one moved pin exits 1 and names it, a renamed net that still matches
/// exits 1, and malformed JSON exits 2 with the reason on stderr and no report. `--full` may come
/// anywhere. A saved project compares with its own export.
#[test]
fn cli_compare_exit_codes() -> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch()?;
    let (reference, copy, moved, broken) = (dir.0.join("a.json"), dir.0.join("b.json"), dir.0.join("c.json"), dir.0.join("d.json"));
    let renamed = dir.0.join("e.json");
    fs::write(&reference, netlist(false))?;
    let text = netlist(false);
    assert_eq!(text.matches(r#""name":"N1","names":["N1"]"#).count(), 1);
    fs::write(&renamed, text.replace(r#""name":"N1","names":["N1"]"#, r#""name":"VIN","names":["VIN"]"#))?;
    fs::write(&copy, netlist(false))?;
    fs::write(&moved, netlist(true))?;
    fs::write(&broken, "{\"format\":")?;

    let same = compare(&[&reference, &copy])?;
    assert_eq!(same.status.code(), Some(0), "{}", String::from_utf8_lossy(&same.stderr));
    let report = String::from_utf8(same.stdout)?;
    assert!(report.contains(r#""matches":true"#), "{report}");
    assert!(same.stderr.is_empty());

    let differs = compare(&[&reference, &copy, &moved])?;
    assert_eq!(differs.status.code(), Some(1), "{}", String::from_utf8_lossy(&differs.stderr));
    let report = String::from_utf8(differs.stdout)?;
    assert!(report.contains(r#""kind":"terminal_moved""#) && report.contains(r#""part":"component-1""#), "{report}");
    assert!(report.contains(r#""terminal":"3""#), "{report}");

    let notes_only = compare(&[&reference, &renamed])?;
    assert_eq!(notes_only.status.code(), Some(1), "{}", String::from_utf8_lossy(&notes_only.stderr));
    let report = String::from_utf8(notes_only.stdout)?;
    assert!(report.contains(r#""matches":true"#) && report.contains(r#""identical":false"#), "{report}");

    let last = compare(&[reference.as_os_str(), moved.as_os_str(), OsStr::new("--full")])?;
    assert_eq!(last.status.code(), Some(1), "{}", String::from_utf8_lossy(&last.stderr));
    assert!(String::from_utf8(last.stdout)?.contains(r#""status":["same","differs"]"#));

    let full = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).args(["compare", "--full"]).arg(&reference).arg(&moved).output()?;
    assert_eq!(full.status.code(), Some(1));
    let report = String::from_utf8(full.stdout)?;
    assert!(report.contains(r#""status":["same","differs"]"#), "{report}");

    for args in [&[&reference, &broken][..], &[&reference], &[&reference, &dir.0.join("absent.json")]] {
        let refused = compare(args)?;
        assert_eq!(refused.status.code(), Some(2), "{args:?}");
        assert!(refused.stdout.is_empty(), "{args:?}: {}", String::from_utf8_lossy(&refused.stdout));
        assert!(String::from_utf8_lossy(&refused.stderr).starts_with("pcbcraft-cli: "), "{args:?}");
    }

    let too_many = compare(&[&broken; 9])?;
    assert_eq!(too_many.status.code(), Some(2));
    assert!(too_many.stdout.is_empty());
    assert!(String::from_utf8(too_many.stderr)?.contains("a comparison reads 2 to 8 inputs, not 9"));

    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &Default::default())?;
    let saved = dir.0.join("saved.pc");
    fs::write(&saved, pcbcraft_engine::persistence::encode_packed(editor.snapshot().ok_or("missing synthetic project")?)?)?;
    let export = editor.execute(pcbcraft_engine::netlist::EXPORT_NETLIST, &Default::default())?;
    let text = export["netlist"]["files"][0]["contents"].as_str().ok_or("missing export text")?;
    let exported = dir.0.join("saved-netlist.json");
    fs::write(&exported, text)?;
    let own = compare(&[&saved, &exported])?;
    assert_eq!(own.status.code(), Some(0), "{}", String::from_utf8_lossy(&own.stderr));
    let other = compare(&[&saved, &reference])?;
    assert_eq!(other.status.code(), Some(1), "{}", String::from_utf8_lossy(&other.stderr));
    Ok(())
}
