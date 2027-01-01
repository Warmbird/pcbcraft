#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::erc::{ConnectionKind, RUN};
use crate::persistence::{CURRENT_PROJECT_FORMAT, Documents, ENTRY_POINT, decode_documents, decode_packed, encode, encode_documents, encode_packed};
use crate::schematic::ElectricalType;
use crate::{CONNECT_PINS, CommandError, PLACE_SYMBOL};

const OUTPUT: ConnectionKind = ConnectionKind::Pin(ElectricalType::Output);

/// Two op-amp outputs joined on one net: one `output:output` error under the default table.
fn driven_net() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    for x_nm in [0, 50_800_000] {
        session.apply(PLACE_SYMBOL, &json!({"definition":"op-amp","x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let project = session.project().unwrap();
    let out = |index: usize| project.symbols()[index].terminals().into_iter().find(|terminal| terminal.number() == "OUT").unwrap().inspect();
    let params = json!({"from":out(0),"to":out(1),"expected_revision":session.revision()});
    session.apply(CONNECT_PINS, &params).unwrap();
    session
}

fn set(session: &mut Session, cell: &str, severity: &str) -> Value {
    session.execute(SET_PIN_CONFLICT, &json!({"cell":cell,"severity":severity,"expected_revision":session.revision()})).unwrap()
}

/// The single pin-conflict finding of a fresh run, or `None` when the net passes.
fn conflict(session: &mut Session) -> Option<Value> {
    let ran = session.execute(RUN, &json!({})).unwrap();
    let rules = ran["erc_report"]["rules"].as_array().unwrap();
    let rule = rules.iter().find(|rule| rule["rule"] == "pin_conflict").unwrap();
    let findings = rule["result"]["pin_conflict_check"]["findings"].as_array().unwrap().clone();
    assert!(findings.len() <= 1, "{findings:?}");
    let drivers = rules.iter().find(|rule| rule["rule"] == "multiply_driven").unwrap();
    let check = &drivers["result"]["multiply_driven_check"];
    assert_eq!(check["total_findings"], findings.len());
    assert_eq!(check["findings"].as_array().unwrap().len(), findings.len());
    if let Some(pin) = findings.first() {
        assert_eq!(check["findings"][0]["conflicting_pairs"], json!(["output:output"]));
        assert_eq!(check["findings"][0]["severity"], pin["severity"]);
    }
    findings.into_iter().next()
}

fn entry(documents: &Documents) -> String {
    String::from_utf8(documents[ENTRY_POINT].clone()).unwrap()
}

/// Lines present in `after` but not in `before`, and the reverse, as a minimal line diff.
fn changed_lines(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
    let before: Vec<_> = before.lines().collect();
    let after: Vec<_> = after.lines().collect();
    let removed = before.iter().filter(|line| !after.contains(line)).map(|line| (*line).to_owned()).collect();
    let added = after.iter().filter(|line| !before.contains(line)).map(|line| (*line).to_owned()).collect();
    (removed, added)
}

/// The project's table drives ERC; the finding marks a cell that differs from its default.
/// Undo and Redo move the table with the project like any other edit.
#[test]
fn project_table_sets_finding_severity_and_undo_restores_the_default() {
    let mut session = driven_net();
    let finding = conflict(&mut session).unwrap();
    assert_eq!((finding["cell"].as_str(), finding["severity"].as_str()), (Some("output:output"), Some("error")));
    assert!(finding.get("customized").is_none());
    let default_errors = session.erc_report().unwrap().0.total_errors();

    let revision = session.revision();
    let reply = set(&mut session, "output:output", "warning");
    assert_eq!(
        reply,
        json!({"revision":revision + 1,"erc_pin_conflict_change":{"dry_run":false,"cell":"output:output","before":"error","after":"warning",
            "default":"error","changed":true,"customized_cells":1,"revision":revision + 1}})
    );
    assert_eq!(session.project().unwrap().erc_pin_conflicts().get(OUTPUT, OUTPUT), ConflictSeverity::Warning);
    let finding = conflict(&mut session).unwrap();
    assert_eq!((finding["severity"].as_str(), finding["customized"].as_bool()), (Some("warning"), Some(true)));
    assert_eq!(finding["reason"], json!(ConflictTable::default_reason(OUTPUT, OUTPUT)));
    assert_eq!(session.erc_report().unwrap().0.total_errors() + 2, default_errors);

    set(&mut session, "output:output", "ok");
    assert!(conflict(&mut session).is_none());
    session.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(conflict(&mut session).unwrap()["severity"], "warning");
    session.execute("edit.undo", &json!({})).unwrap();
    assert!(session.project().unwrap().erc_pin_conflicts().is_default());
    assert_eq!(conflict(&mut session).unwrap()["severity"], "error");
    assert_eq!(session.erc_report().unwrap().0.total_errors(), default_errors);
    session.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(conflict(&mut session).unwrap()["severity"], "warning");
}

/// Dry runs, unchanged cells, stale revisions and malformed requests leave the snapshot,
/// revision and history exactly as they were.
#[test]
fn previews_no_ops_and_refusals_create_no_history() {
    let mut session = driven_net();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let unchanged = |session: &Session| {
        assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &before));
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (revision, history.0, history.1));
    };

    let preview =
        session.execute(SET_PIN_CONFLICT, &json!({"cell":"output:output","severity":"ok","dry_run":true,"expected_revision":revision})).unwrap();
    assert_eq!(preview["erc_pin_conflict_change"]["changed"], true);
    assert_eq!(preview["erc_pin_conflict_change"]["customized_cells"], 1);
    unchanged(&session);
    let same = set(&mut session, "output:output", "error");
    assert_eq!(same["erc_pin_conflict_change"]["changed"], false);
    let reset = session.execute(SET_PIN_CONFLICT, &json!({"reset":true,"expected_revision":revision})).unwrap();
    assert_eq!(reset["erc_pin_conflict_change"], json!({"dry_run":false,"reset":true,"changed":false,"customized_cells":0,"revision":revision}));
    unchanged(&session);

    let stale = session.execute(SET_PIN_CONFLICT, &json!({"cell":"output:output","severity":"ok","expected_revision":revision - 1}));
    assert!(matches!(stale, Err(CommandError::StaleRevision { .. })), "{stale:?}");
    for params in [
        json!({"cell":"output:input","severity":"ok"}),
        json!({"cell":"output","severity":"ok"}),
        json!({"cell":"output:output","severity":"fatal"}),
        json!({"cell":"output:output"}),
        json!({"severity":"ok"}),
        json!({"reset":true,"cell":"output:output"}),
        json!({"reset":true,"severity":"ok"}),
    ] {
        let mut params = params;
        params["expected_revision"] = json!(revision);
        let refused = session.execute(SET_PIN_CONFLICT, &params);
        assert!(matches!(refused, Err(CommandError::InvalidParams(_))), "{params}: {refused:?}");
        unchanged(&session);
    }
}

/// A default table writes nothing. The first change adds the block and selects project/89;
/// another edit of the same cell changes exactly that line. Reset restores the original bytes.
/// Folder and packed saves both reopen the table; the diagnostic single-file writer refuses it.
#[test]
fn table_is_stored_as_sorted_lines_and_round_trips() {
    let mut session = driven_net();
    let original = encode_documents(session.snapshot().unwrap()).unwrap();
    let original_entry = entry(&original);
    assert!(!original_entry.contains("erc_pin_conflicts"));

    set(&mut session, "output:output", "warning");
    let first = encode_documents(session.snapshot().unwrap()).unwrap();
    let (removed, added) = changed_lines(&original_entry.replace(CURRENT_PROJECT_FORMAT, "pcbcraft-project/91"), &entry(&first));
    assert!(removed.is_empty(), "the first edit only adds a field: {removed:?}");
    assert_eq!(added, ["  \"erc_pin_conflicts\": {", "    \"output:output\": \"warning\"", "  },"]);
    assert!(encode(session.snapshot().unwrap()).unwrap_err().contains("ERC pin-conflict tables require split documents"));
    assert_eq!(original.keys().collect::<Vec<_>>(), first.keys().collect::<Vec<_>>());
    assert!(original.iter().all(|(path, bytes)| path == ENTRY_POINT || first[path] == *bytes));

    set(&mut session, "output:output", "ok");
    let second = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(
        changed_lines(&entry(&first), &entry(&second)),
        (vec!["    \"output:output\": \"warning\"".into()], vec!["    \"output:output\": \"ok\"".into()])
    );

    set(&mut session, "passive:input", "warning");
    set(&mut session, "input:output", "error");
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let text = entry(&saved);
    let block = text.split("\"erc_pin_conflicts\": {\n").nth(1).unwrap().split("\n  },").next().unwrap();
    assert_eq!(block, "    \"passive:input\": \"warning\",\n    \"input:output\": \"error\",\n    \"output:output\": \"ok\"");

    for reopened in [decode_documents(&saved).unwrap(), decode_packed(&encode_packed(session.snapshot().unwrap()).unwrap()).unwrap().project] {
        assert_eq!(reopened.erc_pin_conflicts(), session.project().unwrap().erc_pin_conflicts());
        assert_eq!(encode_documents(reopened).unwrap(), saved);
    }

    let reset = session.execute(SET_PIN_CONFLICT, &json!({"reset":true,"expected_revision":session.revision()})).unwrap();
    assert_eq!(reset["erc_pin_conflict_change"]["customized_cells"], 0);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
}

/// The table envelope must carry earlier optional project data and step down on reset.
#[test]
fn custom_table_preserves_page_references() {
    let mut session = driven_net();
    session.apply(crate::page_references::SET, &json!({"show":true,"limit":2,"expected_revision":session.revision()})).unwrap();
    let shown = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(entry(&shown).contains("pcbcraft-project/78"));
    set(&mut session, "output:output", "warning");
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(entry(&saved).contains("pcbcraft-project/91"));
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.page_reference_settings(), session.project().unwrap().page_reference_settings());
    assert_eq!(encode_documents(reopened).unwrap(), saved);
    session.execute(SET_PIN_CONFLICT, &json!({"reset":true,"expected_revision":session.revision()})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), shown);
}

/// Comments need an explicit ownership flag under the table header, with or without decoupling.
#[test]
fn custom_table_preserves_comments_and_optional_decoupling() {
    let mut session = driven_net();
    let params = json!({"at":{"x_nm":0,"y_nm":0},"text":"Check","author":"Ada","expected_revision":session.revision()});
    session.execute(crate::review_comments::ADD, &params).unwrap();
    for prior in ["pcbcraft-project/79", "pcbcraft-project/80"] {
        if prior == "pcbcraft-project/80" {
            let params = json!({"default_max_distance_nm":3_000_000,"expected_revision":session.revision()});
            session.execute(crate::decoupling::EDIT, &params).unwrap();
        }
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        assert!(entry(&before).contains(prior));
        set(&mut session, "output:output", "warning");
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        assert!(entry(&saved).contains("pcbcraft-project/91"));
        assert!(crate::persistence::project_owns_comments(&saved[ENTRY_POINT]));
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
        session.execute(SET_PIN_CONFLICT, &json!({"reset":true,"expected_revision":session.revision()})).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Stored tables are read back exactly as a save writes them: anything else is refused
/// rather than silently normalized or dropped.
#[test]
fn malformed_stored_tables_are_refused() {
    let mut session = driven_net();
    set(&mut session, "output:output", "warning");
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let text = entry(&saved);
    let line = "    \"output:output\": \"warning\"";
    let format = "\"format\": \"pcbcraft-project/91\"";
    let cases = [
        ("unknown cell", "non-canonical ERC pin-conflict cell `output:fuse`", text.replace(line, "    \"output:fuse\": \"warning\"")),
        ("non-canonical cell", "non-canonical ERC pin-conflict cell `output:input`", text.replace(line, "    \"output:input\": \"warning\"")),
        ("unknown severity", "unknown ERC conflict severity `fatal`", text.replace(line, "    \"output:output\": \"fatal\"")),
        ("default severity", "cell `output:output` repeats its default", text.replace(line, "    \"output:output\": \"error\"")),
        ("duplicate cell", "duplicate ERC pin-conflict cell `output:output`", text.replace(line, &format!("{line},\n{line}"))),
        ("empty table", "an empty ERC pin-conflict table must be omitted", text.replace(&format!("{line}\n"), "")),
        ("null table", "expected a map of ERC pin-conflict cells to severities", text.replace(&format!("{{\n{line}\n  }}"), "null")),
        ("older header", "erc_pin_conflicts requires", text.replace(format, "\"format\": \"pcbcraft-project/68\"")),
    ];
    for (name, expected, changed) in cases {
        assert_ne!(changed, text, "{name}: the case must change the entry point");
        let mut documents = saved.clone();
        documents.insert(ENTRY_POINT.into(), changed.into_bytes());
        let error = decode_documents(&documents).err().unwrap_or_else(|| panic!("{name} must be refused"));
        assert!(error.contains(expected), "{name}: {error}");
    }
}

/// The base envelope opens without overrides and keeps its header.
#[test]
fn previous_project_header_loads_with_the_default_table() {
    let session = driven_net();
    let current = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(entry(&current).contains(CURRENT_PROJECT_FORMAT));
    let reopened = decode_documents(&current).unwrap();
    assert!(reopened.erc_pin_conflicts().is_default());
    assert_eq!(encode_documents(reopened).unwrap(), current);
}

/// Preview and apply both refuse customizing the table on projects without current storage
/// without modifying the snapshot, revision or undo/redo history.
#[test]
fn customizing_table_requires_current_project_storage() {
    let mut project = driven_net().project().unwrap().clone();
    project.layout = None;
    let mut session = Session::default();
    session.open_snapshot(Arc::new(project));
    assert!(!session.project().unwrap().supports_pin_function_storage());
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let expected = "A project pin-conflict table requires current project storage.";
    for dry_run in [true, false] {
        let request = json!({"cell":"output:output","severity":"warning","dry_run":dry_run,"expected_revision":revision});
        let refused = session.execute(SET_PIN_CONFLICT, &request);
        assert!(matches!(&refused, Err(CommandError::InvalidParams(message)) if message == expected), "{refused:?}");
        assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &before));
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (revision, history.0, history.1));
    }
}

/// A read-only session refuses the table edit before reading its parameters.
#[test]
fn read_only_sessions_refuse_table_edits() {
    let session = driven_net();
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(session.snapshot().unwrap());
    let refused = reader.execute(SET_PIN_CONFLICT, &json!({"cell":"output:output","severity":"ok","expected_revision":reader.revision()}));
    assert!(matches!(refused, Err(CommandError::OutOfScope { .. })), "{refused:?}");
    assert!(reader.project().unwrap().erc_pin_conflicts().is_default());
}

/// Reordered `erc_pin_conflicts` keys (for example, ASCII key order written by `serde_json::Value`)
/// decode cleanly and re-encode in canonical table order, including through `start_from_template`.
#[test]
fn reordered_keys_and_templates_keep_table_in_canonical_order() {
    let mut session = driven_net();
    set(&mut session, "passive:input", "warning");
    set(&mut session, "output:output", "ok");
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let canonical_block = "    \"passive:input\": \"warning\",\n    \"output:output\": \"ok\"";
    let reordered_block = "    \"output:output\": \"ok\",\n    \"passive:input\": \"warning\"";
    assert!(entry(&saved).contains(canonical_block));

    let mut reordered = saved.clone();
    reordered.insert(ENTRY_POINT.into(), entry(&saved).replace(canonical_block, reordered_block).into_bytes());
    let reopened = decode_documents(&reordered).unwrap();
    assert_eq!(reopened.erc_pin_conflicts(), session.project().unwrap().erc_pin_conflicts());
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    let template = session.snapshot().unwrap();
    let copy = crate::persistence::start_from_template(&template, "From Template", &Default::default()).unwrap();
    assert_ne!(copy.id(), template.id());
    assert_eq!(copy.erc_pin_conflicts(), template.erc_pin_conflicts());
    let copy_saved = encode_documents(copy).unwrap();
    assert!(entry(&copy_saved).contains(canonical_block));
}

/// BOM-only parts (project/88) remain optional under project/91 and step back to project/88 on reset.
#[test]
fn custom_table_preserves_bom_only_parts() {
    let mut session = driven_net();
    let component = session.project().unwrap().components().next().unwrap().id();
    let edits = json!([{"component":component,"bom_parts":[{"value":"M3 screw","quantity":2}]}]);
    session.execute(crate::part_instances::SET_FIELDS, &json!({"edits":edits,"expected_revision":session.revision()})).unwrap();
    let bom_only = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(entry(&bom_only).contains("pcbcraft-project/88"));

    set(&mut session, "output:output", "warning");
    let combined = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(entry(&combined).contains("pcbcraft-project/91"));
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(reopened.erc_pin_conflicts(), session.project().unwrap().erc_pin_conflicts());
    assert_eq!(reopened.components().next().unwrap().bom_parts.len(), 1);
    assert_eq!(encode_documents(reopened).unwrap(), combined);

    session.execute(SET_PIN_CONFLICT, &json!({"reset":true,"expected_revision":session.revision()})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bom_only);
}
