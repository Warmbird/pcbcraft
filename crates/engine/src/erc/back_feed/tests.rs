use super::*;
use crate::{
    CONNECT_PINS, PLACE_SYMBOL, Session,
    authoring::{Item, Kind, Primitive, publishing::new_library},
    erc,
    library::{
        parts::{Package, Reference},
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

const LIB: &str = "back-feed-test";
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
        let documents = sources::Documents::from([("library.json".into(), new_library(LIB, "Back-feed fixture", LICENSE).unwrap())]);
        let mut fp = Item::new(Kind::Footprint).unwrap();
        fp.id = "pkg-fp".into();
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

    fn register_source(&mut self, id: &str, name: &str) {
        let mut symbol = Item::new(Kind::Symbol).unwrap();
        symbol.id = id.into();
        symbol.name = name.into();
        symbol.objects.clear();
        symbol.objects.insert(
            1,
            Primitive::Pin {
                number: "1".into(),
                name: Some("VOUT".into()),
                electrical_type: ElectricalType::PowerOut,
                alternates: Vec::new(),
                at: Point { x_nm: 0, y_nm: 0 },
                appearance: Some(crate::schematic::PinAppearance::default()),
            },
        );
        self.publish_item(symbol);

        let mut draft = Draft::new_part(Reference { library: LIB.into(), id: id.into(), revision: 1 }).unwrap();
        let Draft::Part(part) = &mut draft else { panic!("expected generic part draft") };
        part.id = id.into();
        part.name = name.into();
        part.packages.insert(
            "pkg".into(),
            Package {
                model: None,
                name: "Test package".into(),
                footprint: Reference { library: LIB.into(), id: "pkg-fp".into(), revision: 1 },
                mapping: BTreeMap::from([("1".into(), vec!["1".into()])]),
                unconnected_pads: BTreeSet::from(["2".into()]),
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
fn diode_from_usb_5v_to_board_5v_lists_back_feed_path() {
    let mut h = Harness::new();
    h.register_source("src", "5V Rail");
    let usb = h.place_part("src");
    let board = h.place_part("src");
    let diode = h.place_bundled("diode");

    // Bundled diode: pin 2 = Anode, pin 1 = Cathode.
    h.connect(&usb, "1", &diode, "2");
    h.connect(&diode, "1", &board, "1");
    h.label_pin(&usb, "1", "USB_5V");
    h.label_pin(&board, "1", "BOARD_5V");
    h.set_rail_voltage("USB_5V", "5");
    h.set_rail_voltage("BOARD_5V", "5");

    let report = erc::run(h.session.project().unwrap(), h.session.revision());
    let bf = report.back_feed().unwrap();
    assert_eq!(bf.total_findings, 1);
    assert_eq!(bf.total_not_checked, 0);
    let f = &bf.findings[0];
    assert_eq!(f.rule, RULE_ID);
    assert_eq!(f.severity, "warning");
    assert_eq!(f.from_rail.name, "USB_5V");
    assert_eq!(f.to_rail.name, "BOARD_5V");
    assert_eq!(f.path.len(), 1);
    assert_eq!(f.path[0].kind, "diode");
    assert_eq!(f.path[0].from_terminal, "2");
    assert_eq!(f.path[0].to_terminal, "1");
    assert!(!f.appearances.is_empty());

    // Waive, persist across save/reopen, and verify stale when rail voltage changes.
    let key = f.key.clone();
    let rev = h.session.revision();
    h.session
        .apply(
            erc::waivers::WAIVE,
            &json!({"finding": {"key": key}, "reason": "Intentional OR-ing diode", "expected_revision": rev}),
        )
        .unwrap();
    let waived = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(waived.back_feed().unwrap().total_findings, 0);
    assert_eq!(waived.waived.len(), 1);

    let encoded = encode_documents(h.session.project().unwrap()).unwrap();
    let reopened = decode_documents(&encoded).unwrap();
    assert_eq!(erc::run(&reopened, 1).back_feed().unwrap().total_findings, 0);

    h.set_rail_voltage("BOARD_5V", "3.3");
    let changed = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(changed.back_feed().unwrap().total_findings, 1);
    assert_eq!(changed.stale_waivers.len(), 1);
    assert_eq!(changed.stale_waivers[0].status, erc::waivers::Stale::Changed);
}

#[test]
fn mosfet_body_diode_and_series_fuse_paths() {
    let mut h = Harness::new();
    h.register_source("src", "Rail");
    let r1 = h.place_part("src");
    let r2 = h.place_part("src");
    let pmos = h.place_bundled("pmos");
    let fuse = h.place_bundled("fuse");

    // PMOS body diode conducts Drain (3) -> Source (2), bridged through a series fuse.
    h.connect(&r1, "1", &fuse, "1");
    h.connect(&fuse, "2", &pmos, "3");
    h.connect(&pmos, "2", &r2, "1");
    h.label_pin(&r1, "1", "V_IN");
    h.label_pin(&r2, "1", "V_SYS");
    h.set_rail_voltage("V_IN", "5");
    h.set_rail_voltage("V_SYS", "5");

    let report = erc::run(h.session.project().unwrap(), h.session.revision());
    let bf = report.back_feed().unwrap();
    assert_eq!(bf.total_findings, 1);
    let f = &bf.findings[0];
    assert_eq!(f.from_rail.name, "V_IN");
    assert_eq!(f.to_rail.name, "V_SYS");
    assert_eq!(f.path.len(), 2);
    assert_eq!(f.path[0].kind, "fuse");
    assert_eq!(f.path[1].kind, "mosfet_body_diode");
    assert_eq!(f.path[1].from_terminal, "3");
    assert_eq!(f.path[1].to_terminal, "2");

    // Marking the PMOS DNP removes the back-feed path.
    h.set_dnp(&pmos, true);
    let dnp = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(dnp.back_feed().unwrap().total_findings, 0);
}

#[test]
fn missing_voltage_and_no_transit_through_third_rail() {
    let mut h = Harness::new();
    h.register_source("src", "Rail");
    let a = h.place_part("src");
    let b = h.place_part("src");
    let c = h.place_part("src");
    let d1 = h.place_bundled("diode");
    let d2 = h.place_bundled("diode");

    h.connect(&a, "1", &d1, "2");
    h.connect(&d1, "1", &b, "1");
    h.connect(&b, "1", &d2, "2");
    h.connect(&d2, "1", &c, "1");
    h.label_pin(&a, "1", "R_A");
    h.label_pin(&b, "1", "R_B");
    h.label_pin(&c, "1", "R_C");
    h.set_rail_voltage("R_A", "5");
    h.set_rail_voltage("R_B", "5");
    // Leave R_C unstated: R_A -> R_B is a finding, R_B -> R_C is not_checked, and R_A -> R_C is NOT emitted.
    let report = erc::run(h.session.project().unwrap(), h.session.revision());
    let bf = report.back_feed().unwrap();
    assert_eq!(bf.total_findings, 1);
    assert_eq!(bf.findings[0].from_rail.name, "R_A");
    assert_eq!(bf.findings[0].to_rail.name, "R_B");
    assert_eq!(bf.total_not_checked, 1);
    assert_eq!(bf.not_checked[0].from_rail_name.as_deref(), Some("R_B"));
    assert_eq!(bf.not_checked[0].to_rail_name.as_deref(), Some("R_C"));
    assert_eq!(bf.not_checked[0].reason, Reason::MissingRailVoltage);
}