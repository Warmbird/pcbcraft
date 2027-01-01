//! Exercise the exact component carried by the desktop build, not a synthetic guest.
use super::*;

/// Validate the shipped bytes before measuring real invocations. In CI also run
/// the pre-snapshot component through Craft, against the same session and inputs.
#[test]
fn python_component_contract_and_snapshot_answers() {
    let mut session = open_session(SessionScope::Edit);
    let before = SnapshotBefore::capture(&session);
    let mut package = bundled_python();
    let manifest = parse_manifest(&package.manifest_bytes, &package.folder).unwrap();
    let mut answers = Vec::new();
    for path in [None, std::env::var_os("PCBCRAFT_PYTHON_PLAIN")] {
        if let Some(path) = path {
            package.component_bytes = std::fs::read(path).unwrap();
        } else if !answers.is_empty() {
            break;
        }
        assert!(package.component_bytes.len() <= MAX_COMPONENT_BYTES);
        craft_plugin_wasm::check_component(&manifest, &package.component_bytes).unwrap();
        let hash = approval_hash(&package.manifest_bytes, &package.component_bytes);
        for _ in 0..2 {
            let input = json!({"script":"print('π' * 800)\nd = dict.fromkeys(args)\n[hash('x'), list(d), list(set(args)), run('schematic.inspect_sheet', {})]", "args":["z","x","y"]});
            let start = Instant::now();
            let outcome = run_package_on_session(&mut session, &package, &hash, "run", &input, Arc::default(), |_| {}).unwrap();
            let usage = outcome.report.usage.unwrap();
            eprintln!("Python call {:?}, {usage:?}", start.elapsed());
            assert_eq!((usage.fuel_limit, usage.memory_limit_bytes, usage.deadline_ms), (1_000_000_000, 64 << 20, 5000));
            assert!(usage.fuel_consumed > 0);
            assert_eq!(outcome.logs, [(LogLevel::Info, "π".repeat(512)), (LogLevel::Debug, format!("fuel_consumed={}", usage.fuel_consumed))]);
            assert_eq!(outcome.result[0], 1_150_814_519_629_043_506_i64); // wasm32, PYTHONHASHSEED=42
            assert_eq!(outcome.result[1], input["args"]);
            assert_eq!(outcome.result[2], input["args"]);
            assert!(outcome.result[3].is_object());
            answers.push(outcome.result);
            before.assert_unchanged(&session);
        }
    }
    assert!(answers.windows(2).all(|pair| pair[0] == pair[1]));
}

#[test]
fn python_errors_and_resource_limits_discard_earlier_edits() {
    let mut session = open_session(SessionScope::Edit);
    let before = SnapshotBefore::capture(&session);
    let package = bundled_python();
    let hash = approval_hash(&package.manifest_bytes, &package.component_bytes);
    for tail in
        ["raise ValueError('x'*20000)", "[None] * (1 << 26)", "'abcdef' * (1 << 25)", "while True: pass", "def again(): return again()\nagain()"]
    {
        let input = json!({"script": format!("run('project.rename', {{'name':'temporary'}})\n{tail}")});
        let (err, _) = *run_package_on_session(&mut session, &package, &hash, "run", &input, Arc::default(), |_| {}).unwrap_err();
        if tail.starts_with("raise") {
            assert!(
                matches!(&err, HostError::InvalidInput { field, reason } if field == "script" && reason.contains("Traceback") && reason.len() <= 4096),
                "{err:?}"
            );
        } else {
            assert!(
                matches!(&err, HostError::Exhausted { .. } | HostError::Trap { .. } | HostError::LimitExceeded { .. })
                    || matches!(
                        &err,
                        HostError::InvalidInput { field, reason }
                            if field == "script"
                                && reason.len() <= 4096
                                && (reason.contains("RecursionError")
                                    || reason.contains("MemoryError")
                                    || (tail.contains("again") && reason.matches("in again").count() > 20))
                    ),
                "{tail}: {err:?}"
            );
        }
        before.assert_unchanged(&session);
    }
}

#[test]
fn python_cancellation_and_stale_revision_prevent_adoption() {
    let mut session = open_session(SessionScope::Edit);
    let package = bundled_python();
    let hash = approval_hash(&package.manifest_bytes, &package.component_bytes);
    let input = json!({"script":"run('project.rename', {'name':'temporary'})\nprint('done')\n42"});
    let before = SnapshotBefore::capture(&session);
    let flag = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&flag);
    let (err, _) = *run_package_on_session(&mut session, &package, &hash, "run", &input, flag, move |event| {
        if matches!(event, Event::Log(LogLevel::Info, _)) {
            stop.store(true, Ordering::Release);
        }
    })
    .unwrap_err();
    assert_eq!(err, HostError::Cancelled);
    before.assert_unchanged(&session);
    let tx = DetachedTransaction::capture(&session).unwrap();
    let completed = run_package_on_detached(tx, &package, &hash, "run", &input, Arc::default(), |_| {}).unwrap();
    session.execute("project.rename", &json!({"name":"concurrent edit"})).unwrap();
    let live = SnapshotBefore::capture(&session);
    let (err, _) = *completed.adopt(&mut session, &AtomicBool::new(false)).unwrap_err();
    assert!(matches!(err, HostError::StaleRevision { .. }));
    assert_eq!(serde_json::to_value(err).unwrap()["kind"], "stale_revision");
    live.assert_unchanged(&session);
}

#[test]
fn python_two_edits_one_undo_and_forbidden_command_poison() {
    let mut session = open_session(SessionScope::Edit);
    let original_name = session.project().unwrap().name.clone();
    let before = SnapshotBefore::capture(&session);
    let package = bundled_python();
    let hash = approval_hash(&package.manifest_bytes, &package.component_bytes);

    let forbidden =
        json!({"script": "run('project.rename', {'name': 'scratch'})\ntry:\n    run('plugin.run', {})\nexcept RuntimeError:\n    pass\n42"});
    let (err, _) = *run_package_on_session(&mut session, &package, &hash, "run", &forbidden, Arc::default(), |_| {}).unwrap_err();
    assert!(matches!(err, HostError::PermissionDenied { .. }), "expected PermissionDenied, got {err:?}");
    before.assert_unchanged(&session);

    let edit = json!({
        "script": "r = run('project.rename', {'name': 'Python Renamed'})\nrun('schematic.place_symbol', {'definition': 'resistor', 'x_nm': 0, 'y_nm': 0, 'expected_revision': r['revision']})\n42"
    });
    let outcome = run_package_on_session(&mut session, &package, &hash, "run", &edit, Arc::default(), |_| {}).unwrap();
    assert!(outcome.changed);
    assert_eq!(outcome.result, 42);
    assert_eq!(session.project().unwrap().name, "Python Renamed");
    assert_eq!(session.project().unwrap().symbols().len(), 1);
    assert_eq!(session.undo.len(), before.undo + 1);
    assert_eq!(session.redo.len(), 0);

    session.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().name, original_name);
    assert_eq!(session.project().unwrap().symbols().len(), 0);
    assert_eq!(session.undo.len(), before.undo);
    assert_eq!(session.redo.len(), 1);

    session.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().name, "Python Renamed");
    assert_eq!(session.project().unwrap().symbols().len(), 1);
    assert_eq!(session.undo.len(), before.undo + 1);
    assert_eq!(session.redo.len(), 0);
}

#[test]
fn python_non_finite_floats_reject_and_rollback_while_none_succeeds() {
    let mut session = open_session(SessionScope::Edit);
    let before = SnapshotBefore::capture(&session);
    let package = bundled_python();
    let hash = approval_hash(&package.manifest_bytes, &package.component_bytes);

    for tail in [
        "float('nan')",
        "float('inf')",
        "float('-inf')",
        "{'reading': float('nan')}",
        "{float('nan'): 1}",
        "[1, (2, {'pos': float('inf')})]",
        "(float('-inf'),)",
        "run('project.rename', {'name': float('nan')})",
        "run('project.rename', {'name': 'bad', 'extra': [float('inf')]})",
        "run('project.rename', {'name': 'bad', 'extra': {'k': float('-inf')}})",
    ] {
        let input = json!({"script": format!("run('project.rename', {{'name': 'scratch'}})\n{tail}")});
        let (err, _) = *run_package_on_session(&mut session, &package, &hash, "run", &input, Arc::default(), |_| {}).unwrap_err();
        assert!(matches!(&err, HostError::InvalidInput { field, reason } if field == "script" && reason.contains("non-finite")), "{tail}: {err:?}");
        before.assert_unchanged(&session);
    }

    let caught_arg = json!({
        "script": "try:\n    run('project.rename', {'name': float('nan')})\n    ok = False\nexcept TypeError:\n    ok = True\nok"
    });
    let outcome = run_package_on_session(&mut session, &package, &hash, "run", &caught_arg, Arc::default(), |_| {}).unwrap();
    assert!(!outcome.changed);
    assert_eq!(outcome.result, json!(true));
    before.assert_unchanged(&session);

    let none_read = json!({"script": "{'missing': None, 'items': [None, 1.5]}"});
    let outcome = run_package_on_session(&mut session, &package, &hash, "run", &none_read, Arc::default(), |_| {}).unwrap();
    assert!(!outcome.changed);
    assert_eq!(outcome.result, json!({"missing": null, "items": [null, 1.5]}));
    before.assert_unchanged(&session);

    let none_edit = json!({"script": "run('project.rename', {'name': 'None Result OK'})\nNone"});
    let outcome = run_package_on_session(&mut session, &package, &hash, "run", &none_edit, Arc::default(), |_| {}).unwrap();
    assert!(outcome.changed);
    assert_eq!(outcome.result, serde_json::Value::Null);
    assert_eq!(session.project().unwrap().name, "None Result OK");
    assert_eq!(session.undo.len(), before.undo + 1);
    assert_eq!(session.redo.len(), 0);
}

#[test]
fn python_typed_command_bindings_read_edit_one_undo_and_refusals() {
    let mut session = open_session(SessionScope::Edit);
    let original_name = session.project().unwrap().name.clone();
    let before = SnapshotBefore::capture(&session);
    let package = bundled_python();
    let hash = approval_hash(&package.manifest_bytes, &package.component_bytes);

    let script = concat!(
        "from pcbcraft_commands import COMMANDS, project, schematic\n",
        "sheet = schematic.inspect_sheet()\n",
        "refusals = []\n",
        "for call in (\n",
        "    lambda: project.rename(),\n",
        "    lambda: project.rename(name='x', bogus=1),\n",
        "    lambda: project.rename('positional'),\n",
        "):\n",
        "    try:\n",
        "        call()\n",
        "    except TypeError as err:\n",
        "        refusals.append(str(err))\n",
        "renamed = project.rename(name='Typed Python')\n",
        "placed = schematic.place_symbol(\n",
        "    definition='resistor',\n",
        "    x_nm=0,\n",
        "    y_nm=0,\n",
        "    expected_revision=renamed['revision'],\n",
        ")\n",
        "{'sheet_ok': isinstance(sheet, dict) and len(sheet) > 0, 'refusals': refusals, 'commands': list(COMMANDS)}\n",
    );
    let input = json!({"script": script});
    let outcome = run_package_on_session(&mut session, &package, &hash, "run", &input, Arc::default(), |_| {}).unwrap();
    assert!(outcome.changed);
    assert_eq!(outcome.report.usage.unwrap().host_calls, 3);
    let mut expected = COMMANDS.to_vec();
    expected.sort_unstable();
    assert_eq!(outcome.result["commands"], json!(expected));
    assert_eq!(outcome.result["sheet_ok"], json!(true));
    let refusals = outcome.result["refusals"].as_array().unwrap();
    assert_eq!(refusals.len(), 3, "{refusals:?}");
    assert!(refusals[0].as_str().unwrap().contains("missing required") && refusals[0].as_str().unwrap().contains("name"), "{refusals:?}");
    assert!(
        refusals[1].as_str().unwrap().contains("unknown")
            && refusals[1].as_str().unwrap().contains("bogus")
            && refusals[1].as_str().unwrap().contains("name"),
        "{refusals:?}"
    );
    assert!(refusals[2].as_str().unwrap().contains("positional") && refusals[2].as_str().unwrap().contains("name"), "{refusals:?}");
    assert_eq!(session.project().unwrap().name, "Typed Python");
    assert_eq!(session.project().unwrap().symbols().len(), 1);
    assert_eq!(session.undo.len(), before.undo + 1);
    assert_eq!(session.redo.len(), 0);

    session.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().name, original_name);
    assert_eq!(session.project().unwrap().symbols().len(), 0);
    assert_eq!(session.undo.len(), before.undo);
    assert_eq!(session.redo.len(), 1);

    session.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().name, "Typed Python");
    assert_eq!(session.project().unwrap().symbols().len(), 1);
    assert_eq!(session.undo.len(), before.undo + 1);
    assert_eq!(session.redo.len(), 0);
}
