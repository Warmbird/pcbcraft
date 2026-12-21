//! `pcbcraft-cli merge` through the built executable, alone and as a Git merge driver.
#![allow(clippy::unwrap_used)]

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use pcbcraft_engine::{
    PLACE_SYMBOL, SET_SYMBOL_FIELDS, Session,
    persistence::{
        CURRENT_PROJECT_FORMAT, Documents, ENTRY_POINT, decode_documents, decode_packed, document_format, encode_documents, encode_packed,
        encode_packed_documents,
    },
};
use serde_json::{Value, json};

/// A project with one resistor, R1.
fn base() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    add(&mut session, 0);
    session
}

fn add(session: &mut Session, column: i64) {
    let revision = session.revision();
    session.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": column * 12_700_000, "y_nm": 0, "expected_revision": revision})).unwrap();
}

/// Give the part at `index` a reference and value.
fn set(session: &mut Session, index: usize, reference: &str, value: &str) {
    let symbol = session.project().unwrap().symbols()[index].id();
    let revision = session.revision();
    session.apply(SET_SYMBOL_FIELDS, &json!({"symbol": symbol, "reference": reference, "value": value, "expected_revision": revision})).unwrap();
}

/// `session` with one more resistor called `reference`.
fn with_part(session: &Session, column: i64, reference: &str) -> Session {
    let mut copy = open(session);
    add(&mut copy, column);
    set(&mut copy, 1, reference, "10k");
    copy
}

fn open(session: &Session) -> Session {
    let mut copy = Session::default();
    copy.open_snapshot(session.snapshot().unwrap());
    copy
}

fn save(session: &Session, path: &Path) -> Vec<u8> {
    let bytes = encode_packed(session.snapshot().unwrap()).unwrap();
    fs::write(path, &bytes).unwrap();
    bytes
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).current_dir(dir).args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// The references and values in the project at `path`.
fn parts(path: &Path) -> Vec<(String, String)> {
    let project = pcbcraft_storage::preview(path).unwrap();
    project.components().map(|part| (part.reference().to_owned(), part.value().to_owned())).collect()
}

/// Two copies that each added a part merge into a new package, and into a new folder from folders.
/// The inputs keep their bytes, and an existing output is refused.
#[test]
fn added_parts_merge_into_a_new_project() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let base = base();
    let copies = [("base.pc", open(&base)), ("ours.pc", with_part(&base, 1, "R10")), ("theirs.pc", with_part(&base, 2, "R20"))];
    let saved: Vec<_> = copies.iter().map(|(name, session)| (*name, save(session, &path(name)))).collect();
    let output = run(dir.path(), &["merge", "base.pc", "ours.pc", "theirs.pc", "merged.pc"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("new internal numbers") && output.stdout.is_empty());
    let references: Vec<_> = parts(&path("merged.pc")).into_iter().map(|(reference, _)| reference).collect();
    assert_eq!(references, ["R1", "R10", "R20"]);
    for (name, bytes) in &saved {
        assert_eq!(&fs::read(path(name)).unwrap(), bytes, "{name}");
    }
    let merged = fs::read(path("merged.pc")).unwrap();
    let again = run(dir.path(), &["merge", "base.pc", "ours.pc", "theirs.pc", "merged.pc"]);
    assert_eq!(again.status.code(), Some(1));
    assert!(text(&again.stderr).contains("already exists"), "{}", text(&again.stderr));
    assert_eq!(fs::read(path("merged.pc")).unwrap(), merged);

    for (name, session) in copies {
        let folder = path(name.trim_end_matches(".pc"));
        pcbcraft_storage::conversion::create(session.snapshot().unwrap(), &folder, pcbcraft_engine::persistence::Encoding::Json).unwrap();
    }
    let output = run(dir.path(), &["merge", "base", "ours", "theirs", "merged"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(parts(&path("merged")), parts(&path("merged.pc")));
    // The folder was written under a hidden name and renamed into place; nothing else is left.
    let names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(!names.iter().any(|name| name.contains(".merge-")), "{names:?}");
    let output = run(dir.path(), &["merge", "base", "ours", "theirs", "ours"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("needs an unused output folder"), "{}", text(&output.stderr));
}

/// One value changed on both sides exits with 3, names the part and writes nothing. Either option
/// settles it for its side and says so.
#[test]
fn a_conflict_is_reported_until_a_side_is_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let base = base();
    save(&base, &dir.path().join("base.pc"));
    for (name, value) in [("ours.pc", "1k"), ("theirs.pc", "2k")] {
        let mut copy = open(&base);
        set(&mut copy, 0, "R1", value);
        save(&copy, &dir.path().join(name));
    }
    let arguments = ["merge", "base.pc", "ours.pc", "theirs.pc", "merged.pc"];
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("R1 (") && text(&output.stderr).contains("changed on both sides: value"), "{}", text(&output.stderr));
    assert!(!dir.path().join("merged.pc").exists());
    for (side, value) in [("--ours", "1k"), ("--theirs", "2k")] {
        let output = run(dir.path(), &[&arguments[..], &[side]].concat());
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        assert!(text(&output.stderr).contains(&format!("settled for {}: R1 (", &side[2..])), "{}", text(&output.stderr));
        assert_eq!(parts(&dir.path().join("merged.pc")), [("R1".to_owned(), value.to_owned())]);
        fs::remove_file(dir.path().join("merged.pc")).unwrap();
    }
    assert_eq!(run(dir.path(), &[&arguments[..], &["--both"]].concat()).status.code(), Some(2));
    assert_eq!(run(dir.path(), &["merge", "base.pc", "ours.pc"]).status.code(), Some(2));
    fs::write(dir.path().join("theirs.pc"), b"PK\x03\x04 damaged").unwrap();
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("could not open theirs.pc"), "{}", text(&output.stderr));
}

/// Git calls the command for `.pc` files: separate edits merge by themselves with nothing left
/// behind, and a conflict stays a Git conflict with our version in the working tree.
#[test]
fn git_merges_packages_with_the_driver() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(dir.path())
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output();
        output.map(|output| (output.status.code(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))))
    };
    if git(&["--version"]).is_err() {
        return;
    }
    let git = |args: &[&str]| git(args).unwrap();
    let package = dir.path().join("board.pc");
    let commit = |session: &Session, message: &str| {
        let bytes = save(session, &package);
        assert_eq!(git(&["commit", "-qam", message]).0, Some(0));
        bytes
    };
    let base = base();
    git(&["init", "-q", "-b", "main"]);
    let driver = format!("'{}' merge %O %A %B %A", env!("CARGO_BIN_EXE_pcbcraft-cli").replace('\\', "/"));
    git(&["config", "merge.pcbcraft.driver", &driver]);
    fs::write(dir.path().join(".gitattributes"), "*.pc merge=pcbcraft\n").unwrap();
    // The writer lock that replacing a package takes stays beside it, as after the editor's Save.
    fs::write(dir.path().join(".gitignore"), ".*.pcbcraft-lock\n").unwrap();
    save(&base, &package);
    git(&["add", "."]);
    commit(&base, "base");
    git(&["branch", "theirs"]);
    git(&["branch", "other"]);

    let ours = with_part(&base, 1, "R10");
    commit(&ours, "ours");
    git(&["checkout", "-q", "theirs"]);
    commit(&with_part(&base, 2, "R20"), "theirs");
    git(&["checkout", "-q", "main"]);
    let (status, message) = git(&["merge", "-q", "--no-edit", "theirs"]);
    assert_eq!(status, Some(0), "{message}");
    assert_eq!(parts(&package).len(), 3);
    assert_eq!(git(&["status", "--porcelain"]).1, "", "nothing is left behind");

    let mut renamed = open(&base);
    set(&mut renamed, 0, "R1", "1k");
    git(&["checkout", "-q", "other"]);
    commit(&renamed, "other");
    git(&["checkout", "-q", "main"]);
    let mut session = Session::default();
    session.open_snapshot(pcbcraft_storage::preview(&package).unwrap());
    set(&mut session, 0, "R1", "2k");
    let ours = commit(&session, "ours again");
    let (status, message) = git(&["merge", "--no-edit", "other"]);
    assert_eq!(status, Some(1), "{message}");
    assert!(message.contains("changed on both sides: value"), "{message}");
    assert_eq!(fs::read(&package).unwrap(), ours);
    assert!(git(&["status", "--porcelain"]).1.starts_with("UU board.pc"));
}

/// Replacing OURS takes the package's writer lock as the editor's Save does: while another program
/// holds it, the merge is refused and the package keeps its bytes. Once free, the package is
/// replaced and keeps its permissions.
#[test]
fn a_replaced_package_respects_its_writer_lock_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let base = base();
    save(&base, &path("base.pc"));
    let ours = save(&with_part(&base, 1, "R10"), &path("ours.pc"));
    save(&with_part(&base, 2, "R20"), &path("theirs.pc"));
    let arguments = ["merge", "base.pc", "ours.pc", "theirs.pc", "ours.pc"];
    let lock = pcbcraft_storage::open_archive_save_lock(&fs::canonicalize(path("ours.pc")).unwrap()).unwrap();
    lock.try_lock().unwrap();
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("Could not lock project for saving"), "{}", text(&output.stderr));
    assert_eq!(fs::read(path("ours.pc")).unwrap(), ours);
    drop(lock);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path("ours.pc"), fs::Permissions::from_mode(0o600)).unwrap();
    }
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(parts(&path("ours.pc")).len(), 3);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(path("ours.pc")).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

/// When THEIRS changed nothing, replacing OURS keeps its bytes but still checks the package under
/// its writer lock: while another program holds the lock the merge is refused, as a merge with
/// changes is, and once the lock is free it succeeds without rewriting the file.
#[test]
fn an_unchanged_package_is_still_checked_under_its_writer_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let base = base();
    save(&base, &path("base.pc"));
    save(&base, &path("theirs.pc"));
    let ours = save(&with_part(&base, 1, "R10"), &path("ours.pc"));
    let arguments = ["merge", "base.pc", "ours.pc", "theirs.pc", "ours.pc"];
    let lock = pcbcraft_storage::open_archive_save_lock(&fs::canonicalize(path("ours.pc")).unwrap()).unwrap();
    lock.try_lock().unwrap();
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("Could not lock project for saving"), "{}", text(&output.stderr));
    drop(lock);
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(fs::read(path("ours.pc")).unwrap(), ours);
}

/// A new output inside an input project folder is refused before anything is written, directly,
/// below a folder that does not exist yet, and through a symbolic link, because that project
/// would no longer open. A sibling output is still written.
#[test]
fn an_output_inside_an_input_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let base = base();
    for (name, session) in [("base", open(&base)), ("ours", with_part(&base, 1, "R10")), ("theirs", with_part(&base, 2, "R20"))] {
        pcbcraft_storage::conversion::create(session.snapshot().unwrap(), &path(name), pcbcraft_engine::persistence::Encoding::Json).unwrap();
    }
    let listing = |name: &str| {
        let mut names: Vec<_> = fs::read_dir(path(name)).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let before: Vec<_> = ["base", "ours", "theirs"].map(listing).into();
    #[allow(unused_mut)]
    let mut outputs = vec!["ours/merged.pc", "theirs/new/merged", "base/merged"];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(path("ours"), path("link")).unwrap();
        outputs.push("link/merged.pc");
    }
    for output in outputs {
        let result = run(dir.path(), &["merge", "base", "ours", "theirs", output]);
        assert_eq!(result.status.code(), Some(1), "{output}: {}", text(&result.stderr));
        assert!(text(&result.stderr).contains("is inside the input project"), "{output}: {}", text(&result.stderr));
    }
    // An entry file names the same project folder as the folder itself.
    for (index, output) in ["base/project.pc", "ours/project.pc", "theirs/project.pc"].into_iter().enumerate() {
        let mut args = ["merge", "base", "ours", "theirs", output];
        let entry = format!("{}/project.json", args[index + 1]);
        args[index + 1] = &entry;
        let result = run(dir.path(), &args);
        assert_eq!(result.status.code(), Some(1), "{entry}: {}", text(&result.stderr));
        assert!(text(&result.stderr).contains("is inside the input project"), "{entry}: {}", text(&result.stderr));
    }
    assert_eq!(before, Vec::from(["base", "ours", "theirs"].map(listing)));
    for name in ["base", "ours", "theirs"] {
        pcbcraft_storage::open(&path(name)).unwrap();
    }
    // Beside the folder is fine, also with entry files as inputs.
    let output = run(dir.path(), &["merge", "base/project.json", "ours/project.json", "theirs/project.json", "beside.pc"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let output = run(dir.path(), &["merge", "base", "ours", "theirs", "merged.pc"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}

/// A schematic-only project with resistor R1, two named nets, and a boardless matching group so
/// stripping its schematic UUIDs produces a strictly valid `pcbcraft-project/85` document set.
fn legacy_85_base() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    add(&mut session, 0);
    for (index, name) in ["RX_D0", "RX_D1"].into_iter().enumerate() {
        let revision = session.revision();
        session
            .apply(
                pcbcraft_engine::net_labels::ADD,
                &json!({
                    "name": name,
                    "style": "local",
                    "x_nm": i64::try_from(index).unwrap() * 2_540_000,
                    "y_nm": 25_400_000,
                    "expected_revision": revision,
                }),
            )
            .unwrap();
    }
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    let nets: Vec<String> = entry["schematic_instances"]["net_registry"]["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| record["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(nets.len(), 2);
    let revision = session.revision();
    session
        .execute(
            "matching_groups.create",
            &json!({
                "expected_revision": revision,
                "name": "RGMII RX",
                "members": [{"kind": "net", "net": nets[0]}, {"kind": "net", "net": nets[1]}],
                "reference": {"kind": "net", "net": nets[0]},
                "tolerance": {"kind": "relative_to_reference", "length_nm": 1_000_000},
            }),
        )
        .unwrap();
    session
}

/// Strip schematic object UUIDs from `session` and stamp `format` (for example
/// `pcbcraft-project/85`) so the documents match a real pre-UUID release.
fn legacy_documents(session: &Session, format: &str) -> Documents {
    let mut documents = encode_documents(session.snapshot().unwrap()).unwrap();
    for (path, bytes) in &mut documents {
        let lists: &[&str] = if path == ENTRY_POINT {
            &["components"]
        } else if path.starts_with("sheets/") {
            &["symbols", "wires", "junctions", "net_labels", "labels", "subsheets"]
        } else {
            continue;
        };
        let mut value: Value = serde_json::from_slice(bytes).unwrap();
        if path == ENTRY_POINT {
            value["format"] = json!(format);
        }
        for list in lists {
            for record in value.get_mut(*list).and_then(Value::as_array_mut).into_iter().flatten() {
                record.as_object_mut().unwrap().remove("uuid");
            }
        }
        *bytes = serde_json::to_vec_pretty(&value).unwrap();
    }
    let raw = decode_documents(&documents).unwrap();
    assert!(!raw.saves_object_ids(), "legacy fixture must not carry saved object IDs");
    assert_eq!(document_format(&documents[ENTRY_POINT]).as_deref(), Some(format));
    documents
}

fn write_packed_documents(documents: &Documents, path: &Path) -> Vec<u8> {
    let bytes = encode_packed_documents(documents.clone()).unwrap();
    fs::write(path, &bytes).unwrap();
    bytes
}

fn write_folder_documents(documents: &Documents, root: &Path) {
    pcbcraft_storage::save(root, None, documents, &mut |_| Ok(())).unwrap();
}

/// Every schematic object's `(Kind, counter, uuid)` sorted for deterministic comparison.
fn saved_object_ids(project: &pcbcraft_engine::Project) -> Vec<(pcbcraft_engine::identity::Kind, u64, String)> {
    assert!(project.saves_object_ids(), "expected saved schematic object IDs");
    let ids: Vec<_> = project
        .object_keys()
        .map(|(kind, counter)| (kind, counter, project.object_uuid(kind, counter).unwrap().to_string()))
        .collect();
    assert!(!ids.is_empty());
    ids
}

/// Number of boardless matching groups reported by `matching_groups.inspect`.
fn matching_group_count(project: std::sync::Arc<pcbcraft_engine::Project>) -> usize {
    let mut session = Session::default();
    session.open_snapshot(project);
    session.execute("matching_groups.inspect", &json!({})).unwrap()["matching_groups"].as_array().unwrap().len()
}

/// Three byte-identical legacy `/85` copies (containing a component, symbol, net labels and a
/// boardless matching group) merge cleanly with zero conflicts: replacing `ours.pc` is a no-op
/// that preserves the exact `/85` package bytes, while writing a new output folder or package
/// adopts permanent `/86` IDs once and leaves every input untouched. Independent normal opens of
/// the legacy package still allocate distinct fresh UUID sets.
#[test]
fn identical_legacy_85_inputs_merge_cleanly_and_preserve_noop_package() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let legacy = legacy_documents(&legacy_85_base(), "pcbcraft-project/85");

    // In-place package merge on three byte-identical /85 packages stays a byte-exact no-op.
    let original = write_packed_documents(&legacy, &path("base.pc"));
    write_packed_documents(&legacy, &path("ours.pc"));
    write_packed_documents(&legacy, &path("theirs.pc"));
    let output = run(dir.path(), &["merge", "base.pc", "ours.pc", "theirs.pc", "ours.pc"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stdout.is_empty() && output.stderr.is_empty(), "{}", text(&output.stderr));
    assert_eq!(fs::read(path("ours.pc")).unwrap(), original, "no-op package merge must preserve exact bytes");
    let raw_ours = decode_packed(&fs::read(path("ours.pc")).unwrap()).unwrap();
    assert_eq!(document_format(&raw_ours.documents[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/85"));
    assert!(!raw_ours.project.saves_object_ids());

    // Writing to a new package upgrades once to /86 with stable IDs and keeps all inputs intact.
    let output = run(dir.path(), &["merge", "base.pc", "ours.pc", "theirs.pc", "merged.pc"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let merged_packed = decode_packed(&fs::read(path("merged.pc")).unwrap()).unwrap();
    assert_eq!(document_format(&merged_packed.documents[ENTRY_POINT]).as_deref(), Some(CURRENT_PROJECT_FORMAT));
    let packed_ids = saved_object_ids(&merged_packed.project);
    assert_eq!(saved_object_ids(&pcbcraft_storage::preview(&path("merged.pc")).unwrap()), packed_ids);
    assert_eq!(matching_group_count(merged_packed.project), 1);
    for name in ["base.pc", "ours.pc", "theirs.pc"] {
        assert_eq!(fs::read(path(name)).unwrap(), original, "{name}");
    }

    // Identical /85 folders merge cleanly into a new /86 folder without mutating input folders.
    for name in ["base", "ours", "theirs"] {
        write_folder_documents(&legacy, &path(name));
    }
    let output = run(dir.path(), &["merge", "base", "ours", "theirs", "merged"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let (merged_raw, root) = pcbcraft_storage::preview_raw_with_folder_root(&path("merged")).unwrap();
    assert!(root.is_some());
    let folder_ids = saved_object_ids(&merged_raw);
    assert_eq!(saved_object_ids(&pcbcraft_storage::preview(&path("merged")).unwrap()), folder_ids);
    assert_eq!(parts(&path("merged")), parts(&path("base")));
    assert_eq!(matching_group_count(merged_raw), 1);
    for name in ["base", "ours", "theirs"] {
        assert!(!pcbcraft_storage::preview_raw_with_folder_root(&path(name)).unwrap().0.saves_object_ids(), "{name}");
    }

    // Normal independent opens of the legacy /85 package still allocate fresh independent UUIDs.
    let first = pcbcraft_storage::preview(&path("base.pc")).unwrap();
    let second = pcbcraft_storage::preview(&path("base.pc")).unwrap();
    assert_ne!(saved_object_ids(&first), saved_object_ids(&second));
}

/// Disjoint edits in legacy `/85` packed and folder copies merge without spurious UUID conflicts
/// and adopt permanent `/86` object IDs once when saving the merged result (both for new outputs
/// and for in-place package replacement).
#[test]
fn disjoint_edits_in_legacy_85_folder_and_packed_copies_merge_and_adopt_ids_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let base = legacy_85_base();
    let ours = with_part(&base, 1, "R10");
    let theirs = with_part(&base, 2, "R20");
    let base_docs = legacy_documents(&base, "pcbcraft-project/85");
    let ours_docs = legacy_documents(&ours, "pcbcraft-project/85");
    let theirs_docs = legacy_documents(&theirs, "pcbcraft-project/85");

    // Packed copies -> new merged.pc.
    let base_bytes = write_packed_documents(&base_docs, &path("base.pc"));
    let ours_bytes = write_packed_documents(&ours_docs, &path("ours.pc"));
    let theirs_bytes = write_packed_documents(&theirs_docs, &path("theirs.pc"));
    let output = run(dir.path(), &["merge", "base.pc", "ours.pc", "theirs.pc", "merged.pc"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("new internal numbers"), "{}", text(&output.stderr));
    let merged_packed = decode_packed(&fs::read(path("merged.pc")).unwrap()).unwrap();
    assert_eq!(document_format(&merged_packed.documents[ENTRY_POINT]).as_deref(), Some(CURRENT_PROJECT_FORMAT));
    let packed_ids = saved_object_ids(&merged_packed.project);
    assert_eq!(saved_object_ids(&pcbcraft_storage::preview(&path("merged.pc")).unwrap()), packed_ids);
    let references: Vec<_> = parts(&path("merged.pc")).into_iter().map(|(reference, _)| reference).collect();
    assert_eq!(references, ["R1", "R10", "R20"]);
    assert_eq!(matching_group_count(merged_packed.project), 1);
    assert_eq!(fs::read(path("base.pc")).unwrap(), base_bytes);
    assert_eq!(fs::read(path("ours.pc")).unwrap(), ours_bytes);
    assert_eq!(fs::read(path("theirs.pc")).unwrap(), theirs_bytes);

    // Packed copies -> in-place replacement of ours.pc adopts IDs once and writes /86.
    let output = run(dir.path(), &["merge", "base.pc", "ours.pc", "theirs.pc", "ours.pc"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let replaced = decode_packed(&fs::read(path("ours.pc")).unwrap()).unwrap();
    assert_eq!(document_format(&replaced.documents[ENTRY_POINT]).as_deref(), Some(CURRENT_PROJECT_FORMAT));
    let replaced_ids = saved_object_ids(&replaced.project);
    assert_eq!(saved_object_ids(&pcbcraft_storage::preview(&path("ours.pc")).unwrap()), replaced_ids);
    let references: Vec<_> = parts(&path("ours.pc")).into_iter().map(|(reference, _)| reference).collect();
    assert_eq!(references, ["R1", "R10", "R20"]);
    assert_eq!(matching_group_count(replaced.project), 1);

    // Folder copies -> new merged folder.
    write_folder_documents(&base_docs, &path("base"));
    write_folder_documents(&ours_docs, &path("ours"));
    write_folder_documents(&theirs_docs, &path("theirs"));
    let output = run(dir.path(), &["merge", "base", "ours", "theirs", "merged"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let (merged_folder, root) = pcbcraft_storage::preview_raw_with_folder_root(&path("merged")).unwrap();
    assert!(root.is_some());
    let folder_ids = saved_object_ids(&merged_folder);
    assert_eq!(saved_object_ids(&pcbcraft_storage::preview(&path("merged")).unwrap()), folder_ids);
    let references: Vec<_> = parts(&path("merged")).into_iter().map(|(reference, _)| reference).collect();
    assert_eq!(references, ["R1", "R10", "R20"]);
    assert_eq!(matching_group_count(merged_folder), 1);
    for name in ["base", "ours", "theirs"] {
        assert!(!pcbcraft_storage::preview_raw_with_folder_root(&path(name)).unwrap().0.saves_object_ids(), "{name}");
    }
}

/// Already-saved `/86` schematic UUIDs stay intact through packed and folder merges, including on
/// newly added objects of `theirs` whose internal numeric counters were renumbered.
#[test]
fn merge_preserves_already_saved_object_uuids() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let base = base();
    let ours = with_part(&base, 1, "R10");
    let theirs = with_part(&base, 2, "R20");

    let uuid_by_reference = |project: std::sync::Arc<pcbcraft_engine::Project>, reference: &str| -> (String, String) {
        let mut session = Session::default();
        session.open_snapshot(project);
        let inspected = session.inspect();
        let component = inspected["project"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["reference"].as_str() == Some(reference))
            .unwrap();
        let component_id = component["id"].as_str().unwrap();
        let component_uuid = component["uuid"].as_str().unwrap().to_owned();
        let symbol_uuid = inspected["project"]["sheets"][0]["schematic"]["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .find(|symbol| symbol["component"].as_str() == Some(component_id))
            .unwrap()["uuid"]
            .as_str()
            .unwrap()
            .to_owned();
        (component_uuid, symbol_uuid)
    };
    let expected_r1 = uuid_by_reference(base.snapshot().unwrap(), "R1");
    let expected_r10 = uuid_by_reference(ours.snapshot().unwrap(), "R10");
    let expected_r20 = uuid_by_reference(theirs.snapshot().unwrap(), "R20");

    save(&base, &path("base.pc"));
    save(&ours, &path("ours.pc"));
    save(&theirs, &path("theirs.pc"));
    let output = run(dir.path(), &["merge", "base.pc", "ours.pc", "theirs.pc", "merged.pc"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));

    for (name, session) in [("base", &base), ("ours", &ours), ("theirs", &theirs)] {
        pcbcraft_storage::conversion::create(session.snapshot().unwrap(), &path(name), pcbcraft_engine::persistence::Encoding::Json).unwrap();
    }
    let output = run(dir.path(), &["merge", "base", "ours", "theirs", "merged"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));

    for merged_path in [path("merged.pc"), path("merged")] {
        let (merged, _) = pcbcraft_storage::preview_raw_with_folder_root(&merged_path).unwrap();
        assert!(merged.saves_object_ids(), "{}", merged_path.display());
        assert_eq!(uuid_by_reference(std::sync::Arc::clone(&merged), "R1"), expected_r1);
        assert_eq!(uuid_by_reference(std::sync::Arc::clone(&merged), "R10"), expected_r10);
        assert_eq!(uuid_by_reference(merged, "R20"), expected_r20);
    }
}
