use super::*;
use crate::{
    Session,
    board::fabrication::EXPORT_FABRICATION,
    library::sources::{
        self,
        lifecycle::{ADOPT, Assertion, FORMAT, OnPlace, PLACED_REVISION_STATE, Policy, Provenance, State},
    },
    persistence::{decode_documents, encode_documents},
};
use serde_json::{Value, json};

thread_local! {
    pub(super) static CLASSIFICATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Use only the repository's original synthetic native-part example.
fn source() -> sources::Documents {
    [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text.into()))
    .collect()
}

/// Build a publisher assertion for a distinct exact native item in the example library.
fn assertion(kind: Kind, id: &str, name: &str, state: &str) -> Assertion {
    Assertion {
        format: FORMAT.into(),
        address: Reference { library: "parts-demo".into(), id: name.into(), revision: 1 },
        target: key(kind, "parts-demo", id, 1),
        scheme: Policy::standard().scheme,
        state: state.into(),
        reason: "Lifecycle report fixture".into(),
        provenance: Provenance { publisher: "Fixture publisher".into() },
    }
}

/// Exercise exact source selection and lifecycle adoption through the shared command dispatcher.
fn adopt(session: &mut Session, assertion: &Assertion, policy: Option<Policy>) {
    let address = &assertion.address;
    let mut params = json!({"library":address.library,"assertion":address.id,"assertion_revision":address.revision,
        "digest":assertion.digest().unwrap(),"expected_revision":session.revision()});
    if let Some(policy) = policy {
        params["policy"] = json!(policy);
    }
    session.execute(ADOPT, &params).unwrap();
}

/// Place one instance and its assigned footprint without any lifecycle gate.
fn place(session: &mut Session, x: i64) -> String {
    place_part(session, "resistor", x)
}

fn place_part(session: &mut Session, id: &str, x: i64) -> String {
    let reference = Reference { library: "parts-demo".into(), id: id.into(), revision: 1 };
    let digest = sources::part_digest(session.libraries().resolve_part(&reference).unwrap());
    session
        .apply(
            crate::part_instances::PLACE_PART,
            &json!({"library":reference.library,"definition":reference.id,"definition_revision":reference.revision,
        "definition_digest":digest,"expected_revision":session.revision(),"x_nm":x,"y_nm":0}),
        )
        .unwrap();
    let project = session.project().unwrap();
    let component = project.component(project.symbols().last().unwrap()).unwrap().id();
    session
        .apply(
            crate::PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component":component,"x_nm":x,"y_nm":0,
        "expected_revision":session.revision()}),
        )
        .unwrap();
    component
}

/// Load only synthetic source records before building the project through normal commands.
fn fixture(assertions: &[&Assertion]) -> Session {
    fixture_with_source(source(), assertions)
}

fn fixture_with_source(mut documents: sources::Documents, assertions: &[&Assertion]) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for assertion in assertions {
        documents.insert(format!("lifecycle-assertions/{}.json", assertion.address.id), assertion.encode().unwrap());
    }
    session.execute(sources::LOAD, &json!({"source":"fixture","documents":documents})).unwrap();
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let layer = session.project().unwrap().board_setup().unwrap().layers().iter().find(|layer| layer.name == "Board Outline").unwrap().id;
    let point = |x_nm: i64, y_nm: i64| json!({"x_nm":x_nm,"y_nm":y_nm});
    session
        .apply(
            crate::ADD_DRAWING,
            &json!({"layer":layer,"points":[point(-5_000_000,-5_000_000),point(10_000_000,-5_000_000),
        point(10_000_000,5_000_000),point(-5_000_000,5_000_000)],"closed":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    session
}

/// Read an actual addressed board capture without a source catalog.
fn report(session: &Session) -> Report {
    session.project().unwrap().boards().next().unwrap().lifecycle_report()
}

/// Place a draft footprint with released symbol and part pins through the same commands as a user.
fn draft_footprint() -> (Session, Assertion, String) {
    let draft = assertion(Kind::Footprint, "resistor-0603", "footprint-review", "draft");
    let part = assertion(Kind::Part, "resistor", "part-review", "released");
    let symbol = assertion(Kind::Symbol, "resistor", "symbol-review", "released");
    let mut session = fixture(&[&draft, &part, &symbol]);
    for pin in [&draft, &part, &symbol] {
        adopt(&mut session, pin, None);
    }
    let component = place(&mut session, 0);
    (session, draft, component)
}

/// Two instances share three exact targets and a policy. Classification runs once per exact
/// target, with no partial rows visible between the deterministic single-instance batches.
#[test]
fn lifecycle_batches_share_exact_target_classifications() {
    let (mut session, draft, first) = draft_footprint();
    let second = place(&mut session, 4_000_000);
    let mut job = session.lifecycle_job(session.project().unwrap().board_target().unwrap()).unwrap();
    CLASSIFICATIONS.set(0);
    assert!(!job.step(0));
    assert_eq!(CLASSIFICATIONS.get(), 0, "capture construction does not classify");
    assert!(!job.step(1));
    assert_eq!(CLASSIFICATIONS.get(), 3);
    assert!(job.take_report().is_none());
    assert!(!job.step(1));
    assert!(job.take_report().is_none());
    assert!(job.step(1));
    let complete = job.take_report().unwrap();
    assert_eq!(CLASSIFICATIONS.get(), 3, "second instance hits the cached released and draft targets");
    assert_eq!(complete.warnings.iter().map(Finding::instance).collect::<Vec<_>>(), vec![first.as_str(), second.as_str()]);
    assert!(complete.warnings.iter().all(|finding| finding.target() == &draft.target));
    assert_eq!(complete, report(&session));
    assert!(job.take_report().is_none());
}

/// The wire result identifies the exact instance, revision and draft state with common provenance.
#[test]
fn non_released_finding_uses_shared_kind() -> Result<(), String> {
    let (mut session, draft, instance) = draft_footprint();
    let capture = report(&session);
    let result = session.execute(EXPORT_FABRICATION, &json!({"board":capture.board.board})).map_err(|error| error.to_string())?;
    let warnings = result["fabrication"]["preflight_warnings"].as_array().ok_or("missing fabrication warnings")?;
    assert_eq!(warnings.len(), 1);
    let warning = &warnings[0];
    assert_eq!(warning["kind"], "placed_revision_state");
    assert_eq!(warning["state_source"], "revision_state");
    assert_eq!(warning["instance"], instance);
    assert_eq!(warning["revision"], json!(draft.target));
    assert_eq!(warning["assertion"], json!(draft.address));
    assert_eq!(warning["state"], "draft");
    assert_eq!(warning["severity"], "info");
    assert!(warning.get("rule_id").is_none(), "no second kind for a non-released revision");
    assert_eq!(serde_json::to_value(&capture.warnings).map_err(|error| error.to_string())?, json!(warnings));
    Ok(())
}

/// Draft plus released siblings yields exactly one advisory, with two paths and no edit or ZIP byte change.
#[test]
fn draft_footprint_yields_one_advisory_on_board_and_output() {
    let (mut session, draft, component) = draft_footprint();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let report = report(&session);
    let [finding] = report.warnings.as_slice() else { panic!("expected one lifecycle warning: {:?}", report.warnings) };
    assert_eq!(finding.code(), PLACED_REVISION_STATE);
    assert_eq!(finding.severity, Severity::Info);
    assert_eq!(finding.instance(), component);
    assert_eq!(finding.target(), &draft.target);
    assert_eq!(finding.assessment().and_then(|row| row.disposition), Some(Disposition::Draft));
    assert!(
        matches!(&finding.paths[..], [DependencyPath::DesiredPartPackage { package, .. }, DependencyPath::AcceptedFootprint { .. }] if package == "0603")
    );
    let args = json!({"board":report.board.board});
    let prepared = session.prepare_fabrication_archive(&args).unwrap();
    assert_eq!(prepared.preflight, report);
    assert_eq!(prepared.archive.bytes(), session.export_fabrication_archive(&args).unwrap().bytes());
    let command = session.execute(EXPORT_FABRICATION, &args).unwrap();
    assert_eq!(command["fabrication"]["preflight_warnings"], serde_json::to_value(&report.warnings).unwrap());
    assert_eq!(command["fabrication"]["preflight_warnings"][0]["severity"], "info");
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), docs);

    let mut offline = Session::default();
    offline.open_snapshot(decode_documents(&docs).unwrap());
    assert_eq!(offline.libraries().lifecycle_assertion(&draft.address).unwrap_err(), "Lifecycle assertion revision is unavailable");
    let reopened = offline.prepare_fabrication_archive(&args).unwrap();
    assert_eq!(reopened.preflight, report);
    assert_eq!(reopened.archive.bytes(), prepared.archive.bytes());
}

/// Three distinct parts share released dependencies, so only their adopted part states appear.
#[test]
fn mixed_part_severities_survive_offline_board_check_and_export() {
    let mut documents = source();
    let mut part: Value = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    for id in ["old-resistor", "retired-resistor"] {
        part["id"] = json!(id);
        documents.insert(format!("parts/{id}.json"), part.to_string());
    }
    let draft = assertion(Kind::Part, "resistor", "new-part", "draft");
    let deprecated = assertion(Kind::Part, "old-resistor", "old-part", "deprecated");
    let obsolete = assertion(Kind::Part, "retired-resistor", "retired-part", "obsolete");
    let symbol = assertion(Kind::Symbol, "resistor", "symbol-review", "released");
    let footprint = assertion(Kind::Footprint, "resistor-0603", "footprint-review", "released");
    let pins = [&draft, &deprecated, &obsolete, &symbol, &footprint];
    let mut session = fixture_with_source(documents, &pins);
    for pin in pins {
        adopt(&mut session, pin, None);
    }
    place(&mut session, 0);
    place_part(&mut session, "old-resistor", 4_000_000);
    place_part(&mut session, "retired-resistor", 8_000_000);

    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut offline = Session::default();
    offline.open_snapshot(decode_documents(&docs).unwrap());
    let capture = report(&offline);
    assert_eq!(capture.warnings.len(), 3);
    for (pin, severity) in [(&draft, Severity::Info), (&deprecated, Severity::Warning), (&obsolete, Severity::Warning)] {
        let row = capture.warnings.iter().find(|row| row.target() == &pin.target).unwrap();
        assert_eq!(row.code(), PLACED_REVISION_STATE);
        assert_eq!(row.severity, severity);
    }
    let args = json!({"board":capture.board.board});
    let prepared = offline.prepare_fabrication_archive(&args).unwrap();
    assert_eq!(prepared.preflight, capture);
    assert!(!prepared.archive.bytes().is_empty());
    let exported = offline.execute(EXPORT_FABRICATION, &args).unwrap();
    assert_eq!(exported["fabrication"]["preflight_warnings"], json!(capture.warnings));
}

/// An outline error still refuses both export paths while the board advisory remains available.
#[test]
fn missing_outline_refuses_export_without_suppressing_board_warnings() {
    let draft = assertion(Kind::Footprint, "resistor-0603", "footprint-review", "draft");
    let mut session = fixture(&[&draft]);
    adopt(&mut session, &draft, None);
    place(&mut session, 0);
    let view = session.project().unwrap().boards().next().unwrap();
    let args = json!({"board":view.target.board});
    let outline = view.drawings()[0].id;
    let expected = view.lifecycle_report();
    assert!(expected.warnings.iter().any(|finding| finding.target() == &draft.target && finding.code() == PLACED_REVISION_STATE));
    assert_eq!(session.prepare_fabrication_archive(&args).unwrap().preflight, expected);
    assert!(session.execute(EXPORT_FABRICATION, &args).is_ok());

    session.apply(crate::DELETE_DRAWING, &json!({"board":args["board"],"drawing":outline,"expected_revision":session.revision()})).unwrap();
    let revision = session.revision();
    for error in [session.prepare_fabrication_archive(&args).unwrap_err(), session.execute(EXPORT_FABRICATION, &args).unwrap_err()] {
        assert!(matches!(error, crate::CommandError::Unavailable(message) if message.contains("closed Board Outline")));
    }
    assert_eq!(report(&session), expected);
    assert_eq!(session.revision(), revision);
}

/// Absence of an adopted assessment and unclassified adopted state are not source failures or release.
#[test]
fn missing_and_unmapped_assessments_are_distinct() {
    let mut custom = assertion(Kind::Footprint, "resistor-0603", "custom-review", "reviewed");
    custom.scheme = Reference { library: "parts-demo".into(), id: "flow".into(), revision: 2 };
    let mut session = fixture(&[&custom]);
    place(&mut session, 0);
    let unknown = report(&session);
    assert_eq!(unknown.warnings.len(), 3);
    assert!(unknown.warnings.iter().all(|row| row.code() == "library.lifecycle.unknown" && row.assessment().is_none()));
    adopt(&mut session, &custom, None);
    let unmapped = report(&session);
    let finding = unmapped.warnings.iter().find(|row| row.target() == &custom.target).unwrap();
    assert_eq!(finding.code(), "library.lifecycle.unavailable");
    let Some(assessment) = finding.assessment() else { panic!("expected the unmapped assessment") };
    assert_eq!(assessment.assertion, custom.address);
    assert_eq!(assessment.scheme, custom.scheme);
    assert!(assessment.disposition.is_none());
    let wire = serde_json::to_value(finding).unwrap();
    assert_eq!(wire["rule_id"], "library.lifecycle.unavailable");
    assert!(wire.get("kind").is_none() && wire.get("state_source").is_none());

    // A scheme may have a policy but omit this state. A display label is not a mapping.
    let mut policy = Policy {
        scheme: custom.scheme.clone(),
        states: vec![State { id: "other".into(), label: "Reviewed".into(), disposition: Disposition::Released, on_place: OnPlace::Allow }],
    };
    adopt(&mut session, &custom, Some(policy.clone()));
    assert_eq!(report(&session), unmapped);
    policy.states[0].id = custom.state.clone();
    adopt(&mut session, &custom, Some(policy));
    assert!(!report(&session).warnings.iter().any(|row| row.target() == &custom.target));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(report(&session), unmapped);
}

/// Shared targets are not collapsed across instances. A pending removal retains the previously
/// accepted placement's exact path without inventing a current native-part assignment.
#[test]
fn retained_placement_warns_without_an_active_schematic_instance() {
    let draft = assertion(Kind::Footprint, "resistor-0603", "footprint-review", "draft");
    let part = assertion(Kind::Part, "resistor", "part-review", "draft");
    let symbol = assertion(Kind::Symbol, "resistor", "symbol-review", "draft");
    let mut session = fixture(&[&draft, &part, &symbol]);
    let first = place(&mut session, 0);
    let second = place(&mut session, 2_540_000);
    for pin in [&draft, &part, &symbol] {
        adopt(&mut session, pin, None);
    }
    let list = report(&session);
    assert!(list.warnings.iter().any(|row| row.target() == &part.target && row.instance() == first));
    let rows: Vec<_> = list.warnings.iter().filter(|row| row.target() == &draft.target).collect();
    assert_eq!(rows.iter().map(|row| row.instance()).collect::<Vec<_>>(), [first.as_str(), second.as_str()]);
    let desired_symbol = list.warnings.iter().find(|row| row.target() == &symbol.target && row.instance() == first).unwrap();
    assert!(matches!(&desired_symbol.paths[..], [DependencyPath::DesiredPartSymbol { .. }]));
    session.apply(crate::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let placed_symbol = session.project().unwrap().symbols()[0].id();
    session.apply(crate::DELETE_SYMBOL, &json!({"symbol":placed_symbol,"expected_revision":session.revision()})).unwrap();
    let after = report(&session);
    let retained = after.warnings.iter().find(|row| row.target() == &draft.target && row.instance() == first).unwrap();
    assert!(matches!(&retained.paths[..], [DependencyPath::AcceptedFootprint { .. }]));
    let retained_symbol = after.warnings.iter().find(|row| row.target() == &symbol.target && row.instance() == first).unwrap();
    assert_eq!(retained_symbol.paths, [DependencyPath::AcceptedSymbol]);
    assert!(!after.warnings.iter().any(|row| row.target().kind == Kind::Part && row.instance() == first));
    assert!(after.warnings.iter().any(|row| row.target() == &part.target && row.instance() == second));
    assert!(after.warnings.iter().any(|row| row.target() == &draft.target && row.instance() == second && row.paths.len() == 2));
}

/// Two symbol drawings share one instance; selecting a released symbol revision would not
/// suppress a warning for a different exact revision of the same definition.
#[test]
fn units_share_one_warning_but_revisions_do_not_share_assessments() {
    let mut documents = source();
    let example = include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json");
    documents.insert("symbols/dual-r1.json".into(), example.into());
    let mut next: Value = serde_json::from_str(example).unwrap();
    next["revision"] = json!(2);
    documents.insert("symbols/dual-r2.json".into(), next.to_string());
    let released = assertion(Kind::Symbol, "dual-amplifier", "unit-review", "released");
    documents.insert("lifecycle-assertions/unit-review.json".into(), released.encode().unwrap());
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.execute(sources::LOAD, &json!({"source":"units","documents":documents})).unwrap();
    adopt(&mut session, &released, None);
    for (revision, x) in [(1, 0), (2, 10_000_000)] {
        let symbol = session.libraries().symbol("parts-demo", "dual-amplifier", revision).unwrap();
        let digest = sources::symbol_digest(&symbol).unwrap();
        session
            .apply(
                crate::PLACE_SYMBOL,
                &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":revision,
            "definition_digest":digest,"x_nm":x,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let part = session.project().unwrap().symbols()[1].component_id();
    session
        .apply(crate::PLACE_UNIT, &json!({"component":part,"unit":"b","x_nm":20_000_000,"y_nm":0,"expected_revision":session.revision()}))
        .unwrap();
    assert_eq!(session.project().unwrap().symbols().len(), 3);
    let report = report(&session);
    let [warning] = report.warnings.as_slice() else { panic!("expected one logical-instance warning: {:?}", report.warnings) };
    assert_eq!(warning.instance(), part);
    assert_eq!(warning.target(), &key(Kind::Symbol, "parts-demo", "dual-amplifier", 2));
    assert_eq!(warning.code(), "library.lifecycle.unknown");
}

/// Append one valid board-only placement and round-trip it through persistence so `by_component`
/// excludes it just like a loaded or imported `pcbcraft-board/61` board.
fn place_board_only(session: &mut Session, reference: &str, x_nm: i64) -> String {
    let definition = session.libraries().footprint("parts-demo", "resistor-0603", 1).unwrap();
    let id = session.project().unwrap().board.footprints().last().map_or(1, |footprint| footprint.id + 1);
    let mut placed = crate::board::Footprint::new(id, 0, 0, crate::schematic::Point { x_nm, y_nm: 0 });
    placed.board_reference = Some(reference.into());
    placed.library = Some("parts-demo".into());
    placed.definition.clone_from(&definition.id);
    placed.definition_revision = definition.revision;
    placed.mapping = Some(BTreeMap::new());
    placed.unconnected_pads = definition.pads.iter().map(|pad| pad.number.clone()).collect();
    let mut project = (*session.snapshot().unwrap()).clone();
    {
        let board = std::sync::Arc::make_mut(&mut project.board);
        board.definitions.insert(definition.key(), definition);
        board.append(placed).unwrap();
    }
    project.numeric_id_high_water = Some(project.allocation_high_water());
    let docs = encode_documents(std::sync::Arc::new(project)).unwrap();
    session.open_snapshot(decode_documents(&docs).unwrap());
    format!("footprint-{id}")
}

/// A board-only placement (`component == 0`, `board_reference: Some(...)`) is excluded from
/// `board.by_component` but still reports its exact footprint revision on board checks and
/// fabrication preflight, yields per placement in batched scans, shares the per-scan assessment
/// cache, and emits zero findings once released.
#[test]
fn board_only_placement_reports_draft_and_clears_for_released() {
    let draft = assertion(Kind::Footprint, "resistor-0603", "footprint-draft", "draft");
    let released = assertion(Kind::Footprint, "resistor-0603", "footprint-released", "released");
    let mut session = fixture(&[&draft, &released]);
    adopt(&mut session, &draft, None);
    let fid1 = place_board_only(&mut session, "FID1", 0);
    assert!(session.project().unwrap().board.by_component.is_empty());

    let revision = session.revision();
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let capture = report(&session);
    let [finding] = capture.warnings.as_slice() else {
        panic!("expected one board-only lifecycle warning: {:?}", capture.warnings);
    };
    assert_eq!(finding.code(), PLACED_REVISION_STATE);
    assert_eq!(finding.severity, Severity::Info);
    assert_eq!(finding.instance(), fid1);
    assert_eq!(finding.reference(), "FID1");
    assert_eq!(finding.target(), &draft.target);
    assert_eq!(finding.assessment().and_then(|row| row.disposition), Some(Disposition::Draft));
    assert_eq!(finding.paths, [DependencyPath::AcceptedFootprint { footprint: fid1.clone() }]);

    let args = json!({"board": capture.board.board});
    let prepared = session.prepare_fabrication_archive(&args).unwrap();
    assert_eq!(prepared.preflight, capture);
    let exported = session.execute(EXPORT_FABRICATION, &args).unwrap();
    let warnings = exported["fabrication"]["preflight_warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0]["kind"], "placed_revision_state");
    assert_eq!(warnings[0]["state_source"], "revision_state");
    assert_eq!(warnings[0]["instance"], fid1);
    assert_eq!(warnings[0]["reference"], "FID1");
    assert_eq!(warnings[0]["revision"], json!(draft.target));
    assert_eq!(warnings[0]["assertion"], json!(draft.address));
    assert_eq!(warnings[0]["state"], "draft");
    assert_eq!(warnings[0]["severity"], "info");
    assert_eq!(serde_json::to_value(&capture.warnings).unwrap(), json!(warnings));
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), docs);

    // A second board-only placement yields independently and hits the per-scan assessment cache.
    let fid2 = place_board_only(&mut session, "FID2", 4_000_000);
    let mut job = session.lifecycle_job(session.project().unwrap().board_target().unwrap()).unwrap();
    CLASSIFICATIONS.set(0);
    assert!(!job.step(1));
    assert_eq!(CLASSIFICATIONS.get(), 1);
    assert!(job.take_report().is_none());
    assert!(!job.step(1));
    assert_eq!(CLASSIFICATIONS.get(), 1, "second board-only placement reuses cached classification");
    assert!(job.step(1));
    let batched = job.take_report().unwrap();
    assert_eq!(batched.warnings.iter().map(Finding::instance).collect::<Vec<_>>(), vec![fid1.as_str(), fid2.as_str()]);
    assert_eq!(batched.warnings.iter().map(Finding::reference).collect::<Vec<_>>(), vec!["FID1", "FID2"]);
    assert_eq!(batched, report(&session));

    // Adopting a released assertion clears the warning on both board report and fabrication export.
    adopt(&mut session, &released, None);
    assert!(report(&session).warnings.is_empty());
    let cleared = session.execute(EXPORT_FABRICATION, &args).unwrap();
    assert_eq!(cleared["fabrication"]["preflight_warnings"], json!([]));
}
