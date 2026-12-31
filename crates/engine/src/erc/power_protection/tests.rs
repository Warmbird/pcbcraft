use super::*;
use crate::{
    CONNECT_PINS, PLACE_SYMBOL, Session,
    authoring::{Action, Item, Kind, Primitive, Session as AuthoringSession, publishing::new_library},
    erc,
    library::{
        parts::{CATEGORY_FORMAT, Category, CategoryBinding, Field, FieldType, Package, Reference},
        sources,
    },
    net_labels, nets,
    part_authoring::Record as Draft,
    part_instances::PLACE_PART,
    persistence::{decode_documents, encode_documents},
    schematic::{ElectricalType, Point},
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
                (EXTERNAL_CONNECTOR_FIELD.into(), Field { name: "External connector".into(), value_type: FieldType::Boolean }),
                (OVERCURRENT_PROTECTION_FIELD.into(), Field { name: "Overcurrent protection".into(), value_type: FieldType::Boolean }),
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

    fn place_part(&mut self, id: &str) -> String {
        let x = self.next_x;
        self.next_x += 30_480_000;
        let rev = self.session.revision();
        let out = self
            .session
            .execute(
                PLACE_PART,
                &json!({
                    "part": {"library": LIB, "id": id, "revision": 1},
                    "package": "pkg",
                    "x_nm": x,
                    "y_nm": 0,
                    "expected_revision": rev,
                }),
            )
            .unwrap();
        out["placed"]["symbol"].as_str().unwrap().to_owned()
    }

    fn place_bundled(&mut self, definition: &str) -> String {
        let x = self.next_x;
        self.next_x += 30_480_000;
        let rev = self.session.revision();
        let out = self
            .session
            .execute(PLACE_SYMBOL, &json!({"definition": definition, "x_nm": x, "y_nm": 0, "expected_revision": rev}))
            .unwrap();
        out["placed"]["symbol"].as_str().unwrap().to_owned()
    }

    fn connect(&mut self, sym_a: &str, pin_a: &str, sym_b: &str, pin_b: &str) {
        let rev = self.session.revision();
        self.session
            .apply(
                CONNECT_PINS,
                &json!({
                    "from": {"symbol": sym_a, "terminal": pin_a},
                    "to": {"symbol": sym_b, "terminal": pin_b},
                    "expected_revision": rev,
                }),
            )
            .unwrap();
    }

    fn label_pin(&mut self, sym: &str, pin: &str, name: &str) {
        let project = self.session.project().unwrap();
        let symbol = project.symbols().iter().find(|s| s.id() == sym).unwrap();
        let at = symbol.terminals().into_iter().zip(symbol.pins()).find(|(t, _)| t.number() == pin).unwrap().1;
        let rev = self.session.revision();
        self.session
            .apply(
                net_labels::PLACE,
                &json!({"name": name, "x_nm": at.x_nm, "y_nm": at.y_nm, "expected_revision": rev}),
            )
            .unwrap();
    }

    fn set_rail_voltage(&mut self, net_name: &str, magnitude_v: &str) {
        let rev = self.session.revision();
        self.session
            .apply(
                nets::SET_WORKING_VOLTAGE,
                &json!({
                    "net": net_name,
                    "magnitude_v": magnitude_v,
                    "basis": "dc",
                    "reference": {"kind": "earth"},
                    "expected_revision": rev,
                }),
            )
            .unwrap();
    }

    fn set_dnp(&mut self, sym: &str, dnp: bool) {
        let comp = self.session.project().unwrap().symbols().iter().find(|s| s.id() == sym).unwrap().component_id();
        let rev = self.session.revision();
        self.session
            .apply(
                "schematic.set_component_attributes",
                &json!({"component": comp, "do_not_populate": dnp, "expected_revision": rev}),
            )
            .unwrap();
    }
}

#[test]
fn unprotected_24v_connector_emits_one_waivable_finding() {
    let mut h = Harness::new();
    h.register_part("psu24", "24V Supply", &[("1", "VOUT", ElectricalType::PowerOut)], BTreeMap::new());
    let psu = h.place_part("psu24");
    let conn = h.place_bundled("connector");
    h.connect(&psu, "1", &conn, "1");
    h.label_pin(&psu, "1", "V24");
    h.set_rail_voltage("V24", "24");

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
    h.session
        .apply(
            erc::waivers::WAIVE,
            &json!({"finding": {"key": key}, "reason": "External fuse in harness", "expected_revision": rev}),
        )
        .unwrap();
    let waived_report = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(waived_report.power_protection().unwrap().total_findings, 0);
    assert_eq!(waived_report.waived.len(), 1);
    assert!(waived_report.stale_waivers.is_empty());

    let encoded = encode_documents(h.session.project().unwrap()).unwrap();
    let reopened = decode_documents(&encoded).unwrap();
    let reopened_report = erc::run(&reopened, 1);
    assert_eq!(reopened_report.power_protection().unwrap().total_findings, 0);
    assert_eq!(reopened_report.waived.len(), 1);

    // Changing the rail voltage invalidates the waiver fingerprint.
    h.set_rail_voltage("V24", "12");
    let changed_report = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(changed_report.power_protection().unwrap().total_findings, 1);
    assert_eq!(changed_report.stale_waivers.len(), 1);
    assert_eq!(changed_report.stale_waivers[0].status, erc::waivers::Stale::Changed);
}

#[test]
fn series_fuse_protects_connector_and_dnp_fuse_does_not() {
    let mut h = Harness::new();
    h.register_part("psu24", "24V Supply", &[("1", "VOUT", ElectricalType::PowerOut)], BTreeMap::new());
    let psu = h.place_part("psu24");
    let fuse = h.place_bundled("fuse");
    let conn = h.place_bundled("connector");
    h.connect(&psu, "1", &fuse, "1");
    h.connect(&fuse, "2", &conn, "1");
    h.label_pin(&psu, "1", "V24");
    h.set_rail_voltage("V24", "24");

    let report = erc::run(h.session.project().unwrap(), h.session.revision());
    let prot = report.power_protection().unwrap();
    assert_eq!(prot.total_findings, 0);
    assert_eq!(prot.total_protected, 1);

    // Marking the fuse DNP removes protection, and the connector is on a non-rail net so
    // total_protected drops to 0.
    h.set_dnp(&fuse, true);
    let dnp_report = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(dnp_report.power_protection().unwrap().total_protected, 0);
}

#[test]
fn explicit_fields_return_nets_and_not_checked_reasons() {
    let mut h = Harness::new();
    h.register_part(
        "psu24",
        "24V Supply",
        &[("1", "VOUT", ElectricalType::PowerOut), ("2", "GND", ElectricalType::PowerIn)],
        BTreeMap::new(),
    );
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

    let psu = h.place_part("psu24");
    let conn = h.place_part("custom-conn");
    h.connect(&psu, "1", &conn, "1");
    h.connect(&psu, "2", &conn, "2");
    h.label_pin(&psu, "1", "V24");
    h.label_pin(&psu, "2", "GND");
    h.set_rail_voltage("GND", "0");

    // Missing voltage on V24 emits MissingRailVoltage; GND (0 V DC Earth) is skipped.
    let missing = erc::run(h.session.project().unwrap(), h.session.revision());
    let prot = missing.power_protection().unwrap();
    assert_eq!(prot.total_findings, 0);
    assert_eq!(prot.total_not_checked, 1);
    assert_eq!(prot.not_checked[0].reason, Reason::MissingRailVoltage);

    // Declaring V24 = 24 V produces 1 finding for custom-conn.
    h.set_rail_voltage("V24", "24");
    let active = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(active.power_protection().unwrap().total_findings, 1);

    // Marking custom-conn DNP emits DoNotPopulate instead of a finding.
    h.set_dnp(&conn, true);
    let dnp = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(dnp.power_protection().unwrap().total_findings, 0);
    assert_eq!(dnp.power_protection().unwrap().not_checked[0].reason, Reason::DoNotPopulate);

    // A second custom connector behind a custom PTC (pcbcraft:overcurrent-protection = true) is protected.
    let ptc = h.place_part("ptc");
    let conn2 = h.place_part("custom-conn");
    h.connect(&psu, "1", &ptc, "1");
    h.connect(&ptc, "2", &conn2, "1");
    let protected = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(protected.power_protection().unwrap().total_findings, 0);
    assert_eq!(protected.power_protection().unwrap().total_protected, 1);
}