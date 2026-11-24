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

/// Identical inputs exit 0, one moved pin exits 1 and names it, and malformed JSON exits 2 with
/// the reason on stderr and no report. A saved project compares with its own export.
#[test]
fn cli_compare_exit_codes() -> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch()?;
    let (reference, copy, moved, broken) = (dir.0.join("a.json"), dir.0.join("b.json"), dir.0.join("c.json"), dir.0.join("d.json"));
    fs::write(&reference, netlist(false))?;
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
