use super::*;
use crate::{
    CONNECT_PINS, DELETE_SYMBOL, DRAW_WIRE, PLACE_SYMBOL, SET_SYMBOL_FIELDS, Session,
    authoring::{Action, Item, Kind, Primitive, Session as AuthoringSession, publishing::new_library},
    erc,
    hierarchy::{ADD_LABEL, CREATE_CHILD},
    library::{
        parts::{CATEGORY_FORMAT, Category, CategoryBinding, Field, FieldType, Package, Reference},
        sources,
    },
    net_classes, net_labels, nets,
    part_authoring::Record as Draft,
    part_instances::PLACE_PART,
    persistence::{decode_documents, encode_documents},
    schematic::{ElectricalType, Point, WireEndpoint},
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const LIB: &str = "power-protection-test";
const LICENSE: &str = "MIT OR Apache-2.0";

struct Harness {
    session: Session,
    documents: sources::Documents,
    next_x: i64,
}

impl Harness {
    fn new() -> Self {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": false})).unwrap();
        let category = Category {
            format: CATEGORY_FORMAT.into(),
            library: LIB.into(),
            id: "power".into(),
            revision: 1,
            name: "Power".into(),
            license: LICENSE.into(),
            fields: BTreeMap::from([
                (EXTERNAL_CONNECTOR_FIELD.into(), Field { name: "External connector".into(), value_type: FieldType::Boolean {} }),
                (OVERCURRENT_PROTECTION_FIELD.into(), Field { name: "Overcurrent protection".into(), value_type: FieldType::Boolean {} }),
            ]),
        };
        let documents = sources::Documents::from([
            ("library.json".into(), new_library(LIB, "Power protection fixture", LICENSE).unwrap()),
            ("categories/power.json".into(), category.encode().unwrap()),
        ]);
        let mut fp = Item::new(Kind::Footprint).unwrap();
        fp.id = "pkg-fp".into();
        if let Some(Primitive::Pad { mut pad }) = fp.objects.get(&2).cloned() {
            pad.number = "3".into();
            pad.center = Point { x_nm: 1_500_000, y_nm: 0 };
            let mut editor = AuthoringSession::new(fp, false).unwrap();
            let rev = editor.revision();
            editor.execute(rev, Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
            fp = (*editor.snapshot()).clone();
        }
        let mut h = Self { session, documents, next_x: 0 };
        h.publish_item(fp);
        h
    }

    fn publish_item(&mut self, item: Item) {
        let prepared = self.session.execute(sources::PREPARE_PUBLICATION, &json!({"item": item, "documents": &self.documents})).unwrap();
        self.documents.extend(serde_json::from_value::<sources::Documents>(prepared["documents"].clone()).unwrap());
        self.load_library();
    }

    fn load_library(&mut self) {
        let list = self.session.execute(sources::LOAD, &json!({"source": LIB, "documents": &self.documents})).unwrap();
        let loaded = list.as_array().unwrap().iter().find(|s| s["source"] == LIB).unwrap();
        assert_eq!(loaded["problems"], json!([]));
    }

    fn register_part(&mut self, id: &str, name: &str, pins: &[(&str, &str, ElectricalType)], fields: BTreeMap<String, Value>) {
        self.register_part_with_ranges(id, name, pins, fields, &[]);
    }

    fn register_part_with_ranges(
        &mut self,
        id: &str,
        name: &str,
        pins: &[(&str, &str, ElectricalType)],
        fields: BTreeMap<String, Value>,
        ranges: &[(&str, &str, &str)],
    ) {
        let mut symbol = Item::new(Kind::Symbol).unwrap();
        symbol.id = id.into();
        symbol.name = name.into();
        symbol.objects.clear();
        for (idx, &(number, pin_name, et)) in pins.iter().enumerate() {
            symbol.objects.insert(
                (idx + 1) as u64,
                Primitive::Pin {
                    number: number.into(),
                    name: Some(pin_name.into()),
                    electrical_type: et,
                    alternates: Vec::new(),
                    at: Point { x_nm: 0, y_nm: (idx as i64) * 2_540_000 },
                    appearance: Some(crate::schematic::PinAppearance::default()),
                },
            );
        }
        self.publish_item(symbol);

        let mut draft = Draft::new_part(Reference { library: LIB.into(), id: id.into(), revision: 1 }).unwrap();
        let Draft::Part(part) = &mut draft else { panic!("expected generic part draft") };
        part.id = id.into();
        part.name = name.into();
        part.category = Some(CategoryBinding { definition: Reference { library: LIB.into(), id: "power".into(), revision: 1 }, primary_value: None });
        part.fixed_parameters = fields;
        for &(terminal, min, max) in ranges {
            part.set_supply_range(terminal, min, max).unwrap();
        }
        let mut mapping = BTreeMap::new();
        let mut mapped_pads = BTreeSet::new();
        for (idx, &(number, _, _)) in pins.iter().enumerate() {
            let pad = (idx + 1).to_string();
            mapped_pads.insert(pad.clone());
            mapping.insert(number.into(), vec![pad]);
        }
        let unconnected_pads = ["1", "2", "3"].into_iter().filter(|pad| !mapped_pads.contains(*pad)).map(str::to_owned).collect();
        part.packages.insert(
            "pkg".into(),
            Package {
                model: None,
                name: "Test package".into(),
                footprint: Reference { library: LIB.into(), id: "pkg-fp".into(), revision: 1 },
                mapping,
                unconnected_pads,
            },
        );
        let prepared = self.session.execute(sources::PREPARE_PART_PUBLICATION, &json!({"record": draft, "documents": &self.documents})).unwrap();
        self.documents.extend(serde_json::from_value::<sources::Documents>(prepared["documents"].clone()).unwrap());
        self.load_library();
    }

    fn place_part(&mut self, id: &str, reference: &str, value: &str) -> String {
        let resolved = self.session.execute(sources::RESOLVE_PART, &json!({"library": LIB, "definition": id, "definition_revision": 1})).unwrap();
        let sheet = self.session.project().unwrap().sheet_target();
        let x_nm = self.next_x;
        self.next_x += 30_480_000;
        let rev = self.session.revision();
        self.session
            .apply(
                PLACE_PART,
                &json!({
                    "library": LIB,
                    "definition": id,
                    "definition_revision": 1,
                    "definition_digest": resolved["digest"],
                    "sheet": sheet.id(),
                    "x_nm": x_nm,
                    "y_nm": 0,
                    "expected_revision": rev
                }),
            )
            .unwrap();
        let sym_id = self.session.project().unwrap().symbols().last().unwrap().id();
        let rev = self.session.revision();
        self.session
            .apply(
                SET_SYMBOL_FIELDS,
                &json!({
                    "sheet": sheet.id(),
                    "symbol": sym_id,
                    "reference": reference,
                    "value": value,
                    "expected_revision": rev
                }),
            )
            .unwrap();
        sym_id
    }

    fn place_bundled(&mut self, definition: &str) -> String {
        let x_nm = self.next_x;
        self.next_x += 30_480_000;
        let rev = self.session.revision();
        self.session.apply(PLACE_SYMBOL, &json!({"definition": definition, "x_nm": x_nm, "y_nm": 0, "expected_revision": rev})).unwrap();
        self.session.project().unwrap().symbols().last().unwrap().id()
    }

    fn place_power_symbol(&mut self, id: &str, value: &str) -> String {
        let x_nm = self.next_x;
        self.next_x += 30_480_000;
        let definition = self.session.libraries().latest_symbol("power", id).unwrap();
        let digest = sources::symbol_digest(&definition).unwrap();
        let sheet = self.session.project().unwrap().sheet_target();
        let rev = self.session.revision();
        self.session
            .apply(
                PLACE_SYMBOL,
                &json!({
                    "sheet": sheet.id(),
                    "library": "power",
                    "definition": id,
                    "definition_revision": definition.revision(),
                    "definition_digest": digest,
                    "value": value,
                    "x_nm": x_nm,
                    "y_nm": 0,
                    "expected_revision": rev
                }),
            )
            .unwrap();
        self.session.project().unwrap().symbols().last().unwrap().id()
    }

    fn connect(&mut self, from_sym: &str, from_pin: &str, to_sym: &str, to_pin: &str) {
        let sheet = self.session.project().unwrap().sheet_target();
        let rev = self.session.revision();
        self.session
            .apply(
                CONNECT_PINS,
                &json!({
                    "sheet": sheet.id(),
                    "from": {"symbol": from_sym, "terminal": from_pin},
                    "to": {"symbol": to_sym, "terminal": to_pin},
                    "expected_revision": rev
                }),
            )
            .unwrap();
    }

    fn label_pin(&mut self, sym_id: &str, pin_number: &str, name: &str) {
        let sheet = self.session.project().unwrap().sheet_target();
        let point = {
            let project = self.session.project().unwrap();
            let sym = project.symbols().iter().find(|s| s.id() == sym_id).unwrap();
            let idx = sym.definition.pin_index(pin_number).unwrap();
            sym.pins()[idx]
        };
        let rev = self.session.revision();
        self.session
            .apply(
                net_labels::ADD,
                &json!({
                    "sheet": sheet.id(),
                    "name": name,
                    "style": "global",
                    "x_nm": point.x_nm,
                    "y_nm": point.y_nm,
                    "expected_revision": rev
                }),
            )
            .unwrap();
    }

    fn promote_pin(&mut self, sym_id: &str, pin_number: &str) -> Uuid {
        let sheet = self.session.project().unwrap().sheet_target();
        let rev = self.session.revision();
        self.session
            .apply(
                nets::PROMOTE,
                &json!({
                    "sheet": sheet.id(),
                    "anchor": {"symbol": sym_id, "terminal": pin_number},
                    "expected_revision": rev
                }),
            )
            .unwrap();
        let project = self.session.project().unwrap();
        let electrical = project.borrowed_electrical_connectivity();
        let ids = project.persistent_net_ids().unwrap();
        let sym_ord = project.symbols().iter().find(|s| s.id() == sym_id).unwrap().ordinal;
        for (idx, group) in electrical.nets.iter().enumerate() {
            if group.iter().any(|t| t.symbol == sym_ord && t.number() == pin_number) {
                return ids[idx].unwrap();
            }
        }
        panic!("promoted net id not found");
    }

    fn set_net_voltage_vs_earth(&mut self, net_id: Uuid, value: &str) {
        let project_id = self.session.project().unwrap().id();
        let scope = self.session.project().unwrap().net_scope();
        let rev = self.session.revision();
        self.session
            .apply(
                nets::intent::SET,
                &json!({
                    "version": 1,
                    "target": {"kind": "net", "address": {"project": project_id, "scope": scope, "net": net_id}},
                    "intent": {
                        "working_voltage": {
                            "magnitude": {"value": value, "unit": "V"},
                            "basis": "dc",
                            "reference": {"kind": "earth"}
                        }
                    },
                    "expected_revision": rev
                }),
            )
            .unwrap();
    }

    fn mark_dnp(&mut self, sym_id: &str, dnp: bool) {
        let rev = self.session.revision();
        let attributes = json!({
            "do_not_populate": dnp,
            "exclude_from_bom": false,
            "exclude_from_board": false,
            "exclude_from_simulation": false,
            "exclude_from_position_files": false
        });
        self.session
            .apply(SET_SYMBOL_FIELDS, &json!({"symbol": sym_id, "metadata": {"fields": {}, "attributes": attributes}, "expected_revision": rev}))
            .unwrap();
    }
}

#[test]
fn unprotected_24v_connector_emits_one_waivable_finding() {
    let mut h = Harness::new();
    h.register_part("psu24", "24V Supply", &[("1", "VOUT", ElectricalType::PowerOut)], BTreeMap::new());
    let psu = h.place_part("psu24", "U1", "24V Supply");
    let conn = h.place_bundled("connector");
    h.connect(&psu, "1", &conn, "1");
    h.label_pin(&psu, "1", "V24");
    let v24 = h.promote_pin(&psu, "1");
    h.set_net_voltage_vs_earth(v24, "24");

    let rev_before = h.session.revision();
    let report = erc::run(h.session.project().unwrap(), rev_before);
    assert_eq!(h.session.revision(), rev_before, "ERC run must be read-only");
    let second = erc::run(h.session.project().unwrap(), rev_before);
    assert_eq!(serde_json::to_vec(&report).unwrap(), serde_json::to_vec(&second).unwrap(), "ERC report must be deterministic");

    let prot = report.power_protection().unwrap();
    assert_eq!(prot.total_protected, 0);
    assert_eq!(prot.total_findings, 1);
    assert_eq!(prot.total_not_checked, 0);
    let f = &prot.findings[0];
    assert_eq!(f.rule, RULE_ID);
    assert_eq!(f.severity, "warning");
    assert_eq!(f.rail.name, "V24");
    assert_eq!(f.rail.voltage_volts, "24");
    assert!(f.key.starts_with("power_protection/"));
    assert!(!f.appearances.is_empty());

    // Waive the finding, verify it is hidden and persists across save/reopen.
    let key = f.key.clone();
    let rev = h.session.revision();
    h.session.apply(erc::waivers::WAIVE, &json!({"finding": {"key": key}, "reason": "External fuse in harness", "expected_revision": rev})).unwrap();
    let waived_report = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(waived_report.power_protection().unwrap().total_findings, 0);
    assert_eq!(waived_report.waived.len(), 1);
    assert!(waived_report.stale_waivers.is_empty());

    let encoded = encode_documents(h.session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&encoded).unwrap();
    let reopened_report = erc::run(&reopened, 1);
    assert_eq!(reopened_report.power_protection().unwrap().total_findings, 0);
    assert_eq!(reopened_report.waived.len(), 1);

    // Changing the rail voltage invalidates the waiver fingerprint.
    h.set_net_voltage_vs_earth(v24, "12");
    let changed_report = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(changed_report.power_protection().unwrap().total_findings, 1);
    assert_eq!(changed_report.stale_waivers.len(), 1);
    assert_eq!(changed_report.stale_waivers[0].status, erc::waivers::Stale::Changed);
}

#[test]
fn series_fuse_protects_connector_and_dnp_fuse_does_not() {
    let mut h = Harness::new();
    h.register_part("psu24", "24V Supply", &[("1", "VOUT", ElectricalType::PowerOut)], BTreeMap::new());
    let psu = h.place_part("psu24", "U1", "24V Supply");
    let fuse = h.place_bundled("fuse");
    let conn = h.place_bundled("connector");
    h.connect(&psu, "1", &fuse, "1");
    h.connect(&fuse, "2", &conn, "1");
    h.label_pin(&psu, "1", "V24");
    let v24 = h.promote_pin(&psu, "1");
    h.set_net_voltage_vs_earth(v24, "24");

    let report = erc::run(h.session.project().unwrap(), h.session.revision());
    let prot = report.power_protection().unwrap();
    assert_eq!(prot.total_findings, 0);
    assert_eq!(prot.total_protected, 1);

    // Without the fitted fuse the connector no longer reaches a rail.
    h.mark_dnp(&fuse, true);
    let dnp_report = erc::run(h.session.project().unwrap(), h.session.revision());
    let prot = dnp_report.power_protection().unwrap();
    assert_eq!((prot.total_protected, prot.total_findings, prot.total_not_checked), (0, 0, 0));
}

#[test]
fn fused_contacts_share_one_voltage_result_and_do_not_duplicate_a_direct_contact() {
    let mut h = Harness::new();
    h.register_part("psu24", "24V Supply", &[("1", "VOUT", ElectricalType::PowerOut)], BTreeMap::new());
    let psu = h.place_part("psu24", "U1", "24V Supply");
    let conn = h.place_bundled("header-3");
    h.label_pin(&psu, "1", "V24");
    h.label_pin(&conn, "1", "OUT1");
    h.label_pin(&conn, "2", "OUT2");
    for output in ["OUT1", "OUT1", "OUT2"] {
        let fuse = h.place_bundled("fuse");
        h.label_pin(&fuse, "1", "V24");
        h.label_pin(&fuse, "2", output);
    }
    let missing = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((missing.total_protected, missing.total_findings, missing.total_not_checked), (0, 0, 1));
    let item = &missing.not_checked[0];
    assert_eq!(item.reason, Reason::MissingRailVoltage);
    assert_eq!(item.rail_name.as_deref(), Some("V24"));
    assert!(item.rail.is_some() && item.component.is_some() && item.reference.is_some());
    assert_eq!(item.appearances.len(), 2);
    assert!(item.appearances.iter().all(|app| app.symbol == conn));

    let v24 = h.promote_pin(&psu, "1");
    h.set_net_voltage_vs_earth(v24, "24");
    let protected = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((protected.total_protected, protected.total_findings, protected.total_not_checked), (1, 0, 0));

    h.label_pin(&conn, "3", "V24");
    let direct = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((direct.total_protected, direct.total_findings, direct.total_not_checked), (0, 1, 0));
    assert_eq!(direct.findings[0].terminals, ["3"]);
}

#[test]
fn explicit_fields_return_nets_and_not_checked_reasons() {
    let mut h = Harness::new();
    h.register_part("psu24", "24V Supply", &[("1", "VOUT", ElectricalType::PowerOut), ("2", "GND", ElectricalType::PowerIn)], BTreeMap::new());
    h.register_part(
        "custom-conn",
        "Custom Terminal Block",
        &[("1", "P1", ElectricalType::Passive), ("2", "P2", ElectricalType::Passive)],
        BTreeMap::from([(EXTERNAL_CONNECTOR_FIELD.into(), Value::Boolean { value: true })]),
    );
    h.register_part(
        "ptc",
        "Resettable PTC",
        &[("1", "1", ElectricalType::Passive), ("2", "2", ElectricalType::Passive)],
        BTreeMap::from([(OVERCURRENT_PROTECTION_FIELD.into(), Value::Boolean { value: true })]),
    );

    let psu = h.place_part("psu24", "U1", "24V Supply");
    let conn = h.place_part("custom-conn", "X1", "Terminal");
    h.connect(&psu, "1", &conn, "1");
    h.connect(&psu, "2", &conn, "2");
    h.label_pin(&psu, "1", "V24");
    h.label_pin(&psu, "2", "GND");
    let gnd = h.promote_pin(&psu, "2");
    h.set_net_voltage_vs_earth(gnd, "0");

    // Missing voltage on V24 emits MissingRailVoltage; GND (0 V DC Earth) is skipped.
    let missing = erc::run(h.session.project().unwrap(), h.session.revision());
    let prot = missing.power_protection().unwrap();
    assert_eq!(prot.total_findings, 0);
    assert_eq!(prot.total_not_checked, 1);
    assert_eq!(prot.not_checked[0].reason, Reason::MissingRailVoltage);

    // Declaring V24 = 24 V produces 1 finding for custom-conn.
    let v24 = h.promote_pin(&psu, "1");
    h.set_net_voltage_vs_earth(v24, "24");
    let active = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(active.power_protection().unwrap().total_findings, 1);

    // Marking custom-conn DNP emits DoNotPopulate instead of a finding.
    h.mark_dnp(&conn, true);
    let dnp = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(dnp.power_protection().unwrap().total_findings, 0);
    assert_eq!(dnp.power_protection().unwrap().not_checked[0].reason, Reason::DoNotPopulate);

    // A second custom connector behind a custom PTC (pcbcraft:overcurrent-protection = true) is protected.
    let ptc = h.place_part("ptc", "F1", "PTC");
    let conn2 = h.place_part("custom-conn", "X2", "Terminal");
    h.connect(&psu, "1", &ptc, "1");
    h.connect(&ptc, "2", &conn2, "1");
    let protected = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(protected.power_protection().unwrap().total_findings, 0);
    assert_eq!(protected.power_protection().unwrap().total_protected, 1);
}

/// The connector and diode share a rail referenced to a passive net. Unstated is acceptable;
/// conflicting class voltages on that same reference must block both checks, even after redo.
#[test]
fn conflicting_reference_blocks_protection_and_back_feed() {
    let mut h = Harness::new();
    h.register_part("source", "Supply", &[("1", "VOUT", ElectricalType::PowerOut)], BTreeMap::new());
    let source = h.place_part("source", "U1", "USB");
    let board = h.place_part("source", "U2", "Board");
    let conn = h.place_bundled("connector");
    let diode = h.place_bundled("diode");
    h.label_pin(&source, "1", "USB");
    h.label_pin(&conn, "1", "USB");
    h.label_pin(&diode, "2", "USB");
    h.label_pin(&board, "1", "BOARD");
    h.label_pin(&diode, "1", "BOARD");
    h.label_pin(&conn, "2", "REF");
    let fuse = h.place_bundled("fuse");
    let fused_conn = h.place_bundled("connector");
    h.label_pin(&fuse, "1", "USB");
    h.label_pin(&fuse, "2", "FUSED");
    h.label_pin(&fused_conn, "1", "FUSED");
    let reference = h.promote_pin(&conn, "2");
    let usb = h.promote_pin(&source, "1");
    let board_net = h.promote_pin(&board, "1");
    h.set_net_voltage_vs_earth(board_net, "5");
    let project = h.session.project().unwrap();
    let id = project.id();
    let scope = project.net_scope();
    let address = |net: Uuid| json!({"project": id, "scope": scope, "net": net});
    let params = json!({
        "version": 1, "target": {"kind": "net", "address": address(usb)},
        "intent": {"working_voltage": {"magnitude": {"value": "5", "unit": "V"}, "basis": "dc",
            "reference": {"kind": "net", "address": address(reference)}}},
        "expected_revision": h.session.revision()
    });
    h.session.apply(nets::intent::SET, &params).unwrap();
    let mut classes = Vec::new();
    for value in ["0", "5"] {
        let name = format!("Class{value}V");
        let create = json!({"name": name, "rules": {}, "expected_revision": h.session.revision()});
        h.session.apply(net_classes::CREATE, &create).unwrap();
        let class = h.session.project().unwrap().net_classes().definitions.iter().find(|d| d.name == name).unwrap().id;
        let params = json!({
            "version": 1, "target": {"kind": "net_class", "project": id, "class": class},
            "intent": {"working_voltage": {"magnitude": {"value": value, "unit": "V"}, "basis": "dc", "reference": {"kind": "earth"}}},
            "expected_revision": h.session.revision()
        });
        h.session.apply(nets::intent::SET, &params).unwrap();
        classes.push(class);
    }
    let target = nets::ClassTarget::Persistent { project: id, scope, net: reference };
    let assign = json!({"target": target, "classes": classes, "expected_revision": h.session.revision()});
    h.session.execute(erc::RUN, &json!({})).unwrap();
    h.session.apply(nets::SET_CLASSES, &assign).unwrap();
    assert_eq!(h.session.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");
    let check_conflict = |session: &Session| {
        let report = erc::run(session.project().unwrap(), session.revision());
        let prot = report.power_protection().unwrap();
        let feed = report.back_feed().unwrap();
        assert_eq!((prot.total_protected, prot.total_findings, prot.total_not_checked), (0, 0, 2));
        for (item, symbol) in prot.not_checked.iter().zip([&conn, &fused_conn]) {
            assert_eq!(item.reason, Reason::ConflictingReferenceVoltage);
            assert_eq!(item.rail_name.as_deref(), Some("USB"));
            assert_eq!(&item.appearances[0].symbol, symbol);
        }
        assert_eq!((feed.total_findings, feed.total_not_checked), (0, 1));
        assert_eq!(feed.not_checked[0].reason, erc::back_feed::Reason::ConflictingReferenceVoltage);
    };
    check_conflict(&h.session);
    h.session.apply("edit.undo", &json!({})).unwrap();
    let restored = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(restored.power_protection().unwrap().total_findings, 1);
    assert_eq!(restored.power_protection().unwrap().total_protected, 1);
    assert_eq!(restored.back_feed().unwrap().total_findings, 1);
    h.session.apply("edit.redo", &json!({})).unwrap();
    check_conflict(&h.session);
}

#[test]
fn fused_rail_with_power_symbol_protects_connector() {
    let mut h = Harness::new();
    h.register_part("psu24", "24V Supply", &[("1", "VOUT", ElectricalType::PowerOut)], BTreeMap::new());
    let psu = h.place_part("psu24", "U1", "24V Supply");
    let fuse = h.place_bundled("fuse");
    let conn = h.place_bundled("connector");
    let pwr = h.place_power_symbol("vcc", "+24V_FUSED");

    h.connect(&psu, "1", &fuse, "1");
    h.connect(&fuse, "2", &conn, "1");
    h.connect(&conn, "1", &pwr, "1");
    h.label_pin(&psu, "1", "+24V_RAW");
    let raw = h.promote_pin(&psu, "1");
    let fused = h.promote_pin(&conn, "1");
    h.set_net_voltage_vs_earth(raw, "24");
    h.set_net_voltage_vs_earth(fused, "24");

    // The power symbol makes the fused side a rail, but must not cancel F1.
    let report = erc::run(h.session.project().unwrap(), h.session.revision());
    let prot = report.power_protection().unwrap();
    assert_eq!(prot.total_findings, 0);
    assert_eq!(prot.total_protected, 1);
    assert_eq!(prot.total_not_checked, 0);

    // Marking the fuse DNP exposes the connector on the declared +24V_FUSED rail.
    h.mark_dnp(&fuse, true);
    let dnp = erc::run(h.session.project().unwrap(), h.session.revision());
    let dnp_prot = dnp.power_protection().unwrap();
    assert_eq!(dnp_prot.total_findings, 1);
    assert_eq!(dnp_prot.total_protected, 0);
}

#[test]
fn fused_rail_with_power_in_load_protects_connector() {
    let mut h = Harness::new();
    h.register_part("psu24", "24V Supply", &[("1", "VOUT", ElectricalType::PowerOut)], BTreeMap::new());
    h.register_part("load24", "24V Load", &[("1", "VIN", ElectricalType::PowerIn)], BTreeMap::new());
    let psu = h.place_part("psu24", "U1", "24V Supply");
    let fuse = h.place_bundled("fuse");
    let conn = h.place_bundled("connector");
    let load = h.place_part("load24", "U2", "24V Load");

    h.connect(&psu, "1", &fuse, "1");
    h.connect(&fuse, "2", &conn, "1");
    h.connect(&conn, "1", &load, "1");
    h.label_pin(&psu, "1", "+24V_RAW");
    h.label_pin(&load, "1", "+24V_FUSED");
    let raw = h.promote_pin(&psu, "1");
    let fused = h.promote_pin(&load, "1");
    h.set_net_voltage_vs_earth(raw, "24");
    h.set_net_voltage_vs_earth(fused, "24");

    // A power_in load on the fused rail must not cancel the series fuse from the power_out supply.
    let report = erc::run(h.session.project().unwrap(), h.session.revision());
    let prot = report.power_protection().unwrap();
    assert_eq!(prot.total_findings, 0);
    assert_eq!(prot.total_protected, 1);
    assert_eq!(prot.total_not_checked, 0);
}

#[test]
fn side_branch_fuse_on_driven_rail_still_reports_unprotected_connector() {
    let mut h = Harness::new();
    h.register_part("psu24", "24V Supply", &[("1", "VOUT", ElectricalType::PowerOut)], BTreeMap::new());
    h.register_part("load24", "24V Load", &[("1", "VIN", ElectricalType::PowerIn)], BTreeMap::new());
    let psu = h.place_part("psu24", "U1", "24V Supply");
    let conn = h.place_bundled("connector");
    let fuse = h.place_bundled("fuse");
    let load = h.place_part("load24", "U2", "24V Load");

    // Supply, J1, and F1 all share +24V_RAW; F1 only feeds a side branch to U2.
    h.connect(&psu, "1", &conn, "1");
    h.connect(&psu, "1", &fuse, "1");
    h.connect(&fuse, "2", &load, "1");
    h.label_pin(&psu, "1", "+24V_RAW");
    let raw = h.promote_pin(&psu, "1");
    h.set_net_voltage_vs_earth(raw, "24");

    let report = erc::run(h.session.project().unwrap(), h.session.revision());
    let prot = report.power_protection().unwrap();
    assert_eq!(prot.total_findings, 1);
    assert_eq!(prot.total_protected, 0);
    assert_eq!(prot.findings[0].rail.name, "+24V_RAW");
}

#[test]
fn undriven_input_rail_with_fuse_protects_single_connector_but_reports_two_shared_connectors() {
    let mut h = Harness::new();
    h.register_part("load24", "24V Load", &[("1", "VIN", ElectricalType::PowerIn)], BTreeMap::new());
    let conn1 = h.place_bundled("connector");
    let pwr = h.place_power_symbol("vcc", "+24V_IN");
    let fuse = h.place_bundled("fuse");
    let load = h.place_part("load24", "U1", "24V Load");

    // Single passive input connector on undriven rail +24V_IN, isolated from board load by F1.
    h.connect(&conn1, "1", &pwr, "1");
    h.connect(&conn1, "1", &fuse, "1");
    h.connect(&fuse, "2", &load, "1");
    h.label_pin(&load, "1", "+24V_BOARD");
    let v_in = h.promote_pin(&conn1, "1");
    let v_board = h.promote_pin(&load, "1");
    h.set_net_voltage_vs_earth(v_in, "24");
    h.set_net_voltage_vs_earth(v_board, "24");

    let single = erc::run(h.session.project().unwrap(), h.session.revision());
    let single_prot = single.power_protection().unwrap();
    assert_eq!(single_prot.total_findings, 0);
    assert_eq!(single_prot.total_protected, 1);

    // Adding a second connector directly to +24V_IN leaves both connectors unfused to each other.
    let conn2 = h.place_bundled("connector");
    h.connect(&conn1, "1", &conn2, "1");
    let shared = erc::run(h.session.project().unwrap(), h.session.revision());
    let shared_prot = shared.power_protection().unwrap();
    assert_eq!(shared_prot.total_findings, 2);
    assert_eq!(shared_prot.total_protected, 0);
}

#[test]
fn hierarchical_child_sheet_connector_reports_child_appearance() {
    let mut h = Harness::new();
    h.register_part("psu24", "24V Supply", &[("1", "VOUT", ElectricalType::PowerOut)], BTreeMap::new());
    let parent = h.session.project().unwrap().sheet_target();

    let psu = h.place_part("psu24", "U1", "24V Supply");
    let rev = h.session.revision();
    h.session
        .apply(CREATE_CHILD, &json!({"sheet": parent.id(), "name": "PowerIO", "x_nm": 60_960_000, "y_nm": 0, "expected_revision": rev}))
        .unwrap();
    let child = h.session.project().unwrap().sheets().nth(1).unwrap().target;
    let rev = h.session.revision();
    h.session
        .apply(ADD_LABEL, &json!({"sheet": child.id(), "name": "V24_IO", "direction": "input", "x_nm": 0, "y_nm": 0, "expected_revision": rev}))
        .unwrap();
    let label_id = h.session.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;

    // Wire parent supply U1.1 to the sheet pin for V24_IO.
    let (parent_pin, sheet_pin, bends) = {
        let view = h.session.project().unwrap().for_sheet(parent).unwrap();
        let sym = view.symbols().iter().find(|s| s.id() == psu).unwrap();
        let pin = sym.terminals()[0];
        let sp = WireEndpoint::SheetPin(label_id);
        let from = view.terminal_position(pin).unwrap();
        let to = view.endpoint_position(sp).unwrap();
        let bends = if from.x_nm != to.x_nm && from.y_nm != to.y_nm { vec![Point { x_nm: from.x_nm, y_nm: to.y_nm }] } else { vec![] };
        (pin, sp, bends)
    };
    let rev = h.session.revision();
    h.session
        .apply(
            DRAW_WIRE,
            &json!({
                "sheet": parent.id(),
                "from": parent_pin.inspect(),
                "to": sheet_pin.inspect(),
                "bends": bends,
                "auto_heal": false,
                "expected_revision": rev
            }),
        )
        .unwrap();

    // Place a connector on the child sheet and wire pin 1 to the hierarchical label V24_IO.
    let rev = h.session.revision();
    h.session
        .apply(PLACE_SYMBOL, &json!({"sheet": child.id(), "definition": "connector", "x_nm": 30_480_000, "y_nm": 0, "expected_revision": rev}))
        .unwrap();
    let (child_pin, child_label, child_bends) = {
        let view = h.session.project().unwrap().for_sheet(child).unwrap();
        let conn_sym = view.symbols().last().unwrap();
        let pin = conn_sym.terminals()[0];
        let lbl = WireEndpoint::Label(label_id);
        let from = view.terminal_position(pin).unwrap();
        let to = view.endpoint_position(lbl).unwrap();
        let bends = if from.x_nm != to.x_nm && from.y_nm != to.y_nm { vec![Point { x_nm: from.x_nm, y_nm: to.y_nm }] } else { vec![] };
        (pin, lbl, bends)
    };
    let rev = h.session.revision();
    h.session
        .apply(
            DRAW_WIRE,
            &json!({
                "sheet": child.id(),
                "from": child_pin.inspect(),
                "to": child_label.inspect(),
                "bends": child_bends,
                "auto_heal": false,
                "expected_revision": rev
            }),
        )
        .unwrap();

    h.label_pin(&psu, "1", "V24_HIER");
    let v24 = h.promote_pin(&psu, "1");
    h.set_net_voltage_vs_earth(v24, "24");

    let report = erc::run(h.session.project().unwrap(), h.session.revision());
    let prot = report.power_protection().unwrap();
    assert_eq!(prot.total_findings, 1);
    assert_eq!(prot.total_protected, 0);
    assert_eq!(prot.findings[0].rail.name, "V24_HIER");
    assert_eq!(prot.findings[0].appearances.len(), 1);
    assert_eq!(prot.findings[0].appearances[0].sheet, child);
}

#[test]
fn shared_passive_connectors_behind_fuse_report_unchecked_and_warnings() {
    let mut h = Harness::new();
    h.register_part("load24", "24V Load", &[("1", "VIN", ElectricalType::PowerIn)], BTreeMap::new());
    let conn1 = h.place_bundled("connector");
    let conn2 = h.place_bundled("connector");
    let fuse = h.place_bundled("fuse");
    let load = h.place_part("load24", "U1", "24V Load");

    // Two fitted passive connectors share non-rail net IN behind F1 to undriven rail BOARD (no input-side power symbol).
    h.label_pin(&conn1, "1", "IN");
    h.label_pin(&conn2, "1", "IN");
    h.label_pin(&fuse, "1", "IN");
    h.label_pin(&fuse, "2", "BOARD");
    h.label_pin(&load, "1", "BOARD");

    // Without a voltage on BOARD, both connectors appear in not_checked with addresses.
    let missing = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((missing.total_protected, missing.total_findings, missing.total_not_checked), (0, 0, 2));
    for (item, symbol) in missing.not_checked.iter().zip([&conn1, &conn2]) {
        assert_eq!(item.reason, Reason::MissingRailVoltage);
        assert_eq!(item.rail_name.as_deref(), Some("BOARD"));
        assert!(item.rail.is_some() && item.component.is_some() && item.reference.is_some());
        assert_eq!(item.appearances.len(), 1);
        assert_eq!(&item.appearances[0].symbol, symbol);
    }

    // With a valid 24 V declaration on BOARD, both unisolated connectors emit warnings.
    let board = h.promote_pin(&load, "1");
    h.set_net_voltage_vs_earth(board, "24");
    let warned = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((warned.total_protected, warned.total_findings, warned.total_not_checked), (0, 2, 0));
    for (finding, symbol) in warned.findings.iter().zip([&conn1, &conn2]) {
        assert_eq!(finding.severity, "warning");
        assert_eq!(finding.rail.name, "BOARD");
        assert_eq!(finding.rail.voltage_volts, "24");
        assert_eq!(finding.terminals, ["1"]);
        assert_eq!(&finding.appearances[0].symbol, symbol);
    }

    // Removing the second connector leaves the remaining connector isolated behind F1.
    let rev = h.session.revision();
    h.session.apply(DELETE_SYMBOL, &json!({"symbol": conn2, "expected_revision": rev})).unwrap();
    let protected = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((protected.total_protected, protected.total_findings, protected.total_not_checked), (1, 0, 0));
}

#[test]
fn zero_volt_supplies_keep_fused_and_diode_edges_while_true_returns_stay_excluded() {
    let mut h = Harness::new();
    h.register_part("src", "Supply", &[("1", "VOUT", ElectricalType::PowerOut)], BTreeMap::new());
    h.register_part_with_ranges("rated-load", "Rated 0V Load", &[("1", "VIN", ElectricalType::PowerIn)], BTreeMap::new(), &[("1", "0 V", "5 V")]);
    h.register_part("plain-load", "Unrated Load", &[("1", "GND", ElectricalType::PowerIn)], BTreeMap::new());

    // 5 V source rail referenced to a reference-only true return (REF_GND, absent from tree.rails).
    let src5 = h.place_part("src", "U1", "5V");
    let src3 = h.place_part("src", "U2", "3V3");
    let ref_gnd_load = h.place_part("plain-load", "U3", "Return");
    h.label_pin(&src5, "1", "V5");
    h.label_pin(&src3, "1", "V3");
    h.label_pin(&ref_gnd_load, "1", "REF_GND");

    // 1. Populated 0 V DC Earth source (ZERO_SRC) with fused connector and incoming diode from V5.
    let src0 = h.place_part("src", "U4", "0V Source");
    let fuse0 = h.place_bundled("fuse");
    let conn0 = h.place_bundled("connector");
    let diode0 = h.place_bundled("diode");
    h.label_pin(&src0, "1", "ZERO_SRC");
    h.label_pin(&fuse0, "1", "ZERO_SRC");
    h.label_pin(&fuse0, "2", "ZERO_SRC_IN");
    h.label_pin(&conn0, "1", "ZERO_SRC_IN");
    h.label_pin(&diode0, "2", "V5");
    h.label_pin(&diode0, "1", "ZERO_SRC");

    // 2. Populated rated 0 V DC Earth input (ZERO_RATED) with fused connector and incoming diode from V5.
    let rated0 = h.place_part("rated-load", "U5", "0V Rated");
    let fuse_r = h.place_bundled("fuse");
    let conn_r = h.place_bundled("connector");
    let diode_r = h.place_bundled("diode");
    h.label_pin(&rated0, "1", "ZERO_RATED");
    h.label_pin(&fuse_r, "1", "ZERO_RATED");
    h.label_pin(&fuse_r, "2", "ZERO_RATED_IN");
    h.label_pin(&conn_r, "1", "ZERO_RATED_IN");
    h.label_pin(&diode_r, "2", "V5");
    h.label_pin(&diode_r, "1", "ZERO_RATED");

    // 3. True return controls: REF_GND (reference-only, excluded from tree.rails) and RAIL_GND (in tree.rails).
    // Neither should check connectors or allow diode/fuse transit from V5 into V3.
    let rail_gnd_load = h.place_part("plain-load", "U6", "Rail Return");
    h.label_pin(&rail_gnd_load, "1", "RAIL_GND");
    for (gnd, tag) in [("REF_GND", "A"), ("RAIL_GND", "B")] {
        let direct_conn = h.place_bundled("connector");
        h.label_pin(&direct_conn, "1", gnd);
        let fused_conn = h.place_bundled("connector");
        let gnd_fuse = h.place_bundled("fuse");
        h.label_pin(&gnd_fuse, "1", gnd);
        h.label_pin(&gnd_fuse, "2", &format!("GND_IN_{tag}"));
        h.label_pin(&fused_conn, "1", &format!("GND_IN_{tag}"));
        let d_in = h.place_bundled("diode");
        h.label_pin(&d_in, "2", "V5");
        h.label_pin(&d_in, "1", gnd);
        let d_out = h.place_bundled("diode");
        h.label_pin(&d_out, "2", gnd);
        h.label_pin(&d_out, "1", "V3");
    }

    let ref_gnd = h.promote_pin(&ref_gnd_load, "1");
    let rail_gnd = h.promote_pin(&rail_gnd_load, "1");
    let v5 = h.promote_pin(&src5, "1");
    let v3 = h.promote_pin(&src3, "1");
    let zero_src = h.promote_pin(&src0, "1");
    let zero_rated = h.promote_pin(&rated0, "1");
    h.set_net_voltage_vs_earth(ref_gnd, "0");
    h.set_net_voltage_vs_earth(rail_gnd, "0");
    h.set_net_voltage_vs_earth(zero_src, "0");
    h.set_net_voltage_vs_earth(zero_rated, "0");
    h.set_net_voltage_vs_earth(v3, "3.3");

    let project_id = h.session.project().unwrap().id();
    let scope = h.session.project().unwrap().net_scope();
    let rev = h.session.revision();
    h.session
        .apply(
            nets::intent::SET,
            &json!({
                "version": 1,
                "target": {"kind": "net", "address": {"project": project_id, "scope": scope, "net": v5}},
                "intent": {
                    "working_voltage": {
                        "magnitude": {"value": "5", "unit": "V"},
                        "basis": "dc",
                        "reference": {"kind": "net", "address": {"project": project_id, "scope": scope, "net": ref_gnd}}
                    }
                },
                "expected_revision": rev
            }),
        )
        .unwrap();

    let tree = h.session.project().unwrap().power_tree(h.session.revision()).unwrap();
    assert!(!tree.rails.iter().any(|r| r.name == "REF_GND"), "REF_GND must be reference-only and absent from tree.rails");
    assert!(tree.rails.iter().any(|r| r.name == "RAIL_GND"), "RAIL_GND must be present in tree.rails as a return rail");
    assert!(tree.rails.iter().any(|r| r.name == "ZERO_SRC") && tree.reference_nets.iter().any(|r| r.name == "ZERO_SRC"));
    assert!(tree.rails.iter().any(|r| r.name == "ZERO_RATED") && tree.reference_nets.iter().any(|r| r.name == "ZERO_RATED"));

    let report = erc::run(h.session.project().unwrap(), h.session.revision());
    let prot = report.power_protection().unwrap();
    assert_eq!((prot.total_protected, prot.total_findings, prot.total_not_checked), (2, 0, 0));

    let feed = report.back_feed().unwrap();
    assert_eq!((feed.total_findings, feed.total_not_checked), (2, 0));
    let pairs: Vec<(&str, &str)> = feed.findings.iter().map(|f| (f.from_rail.name.as_str(), f.to_rail.name.as_str())).collect();
    assert_eq!(pairs, [("V5", "ZERO_RATED"), ("V5", "ZERO_SRC")]);
}
