use super::*;
use crate::{
    CONNECT_PINS, PLACE_SYMBOL, SET_SYMBOL_FIELDS, Session,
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
use std::collections::BTreeMap;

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
                unconnected_pads: vec!["2".into()],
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
fn diode_from_usb_5v_to_board_5v_lists_back_feed_path() {
    let mut h = Harness::new();
    h.register_source("src", "5V Rail");
    let usb = h.place_part("src", "U1", "USB 5V");
    let board = h.place_part("src", "U2", "Board 5V");
    let diode = h.place_bundled("diode");

    // Bundled diode: pin 2 = Anode, pin 1 = Cathode.
    h.connect(&usb, "1", &diode, "2");
    h.connect(&diode, "1", &board, "1");
    h.label_pin(&usb, "1", "USB_5V");
    h.label_pin(&board, "1", "BOARD_5V");
    let usb_net = h.promote_pin(&usb, "1");
    let board_net = h.promote_pin(&board, "1");
    h.set_net_voltage_vs_earth(usb_net, "5");
    h.set_net_voltage_vs_earth(board_net, "5");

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
    h.session.apply(erc::waivers::WAIVE, &json!({"finding": {"key": key}, "reason": "Intentional OR-ing diode", "expected_revision": rev})).unwrap();
    let waived = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(waived.back_feed().unwrap().total_findings, 0);
    assert_eq!(waived.waived.len(), 1);

    let encoded = encode_documents(h.session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&encoded).unwrap();
    assert_eq!(erc::run(&reopened, 1).back_feed().unwrap().total_findings, 0);

    h.set_net_voltage_vs_earth(board_net, "3.3");
    let changed = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(changed.back_feed().unwrap().total_findings, 1);
    assert_eq!(changed.stale_waivers.len(), 1);
    assert_eq!(changed.stale_waivers[0].status, erc::waivers::Stale::Changed);
}

#[test]
fn mosfet_body_diode_and_series_fuse_paths() {
    let mut h = Harness::new();
    h.register_source("src", "Rail");
    let r1 = h.place_part("src", "U1", "V_IN");
    let r2 = h.place_part("src", "U2", "V_SYS");
    let pmos = h.place_bundled("pmos");
    let fuse = h.place_bundled("fuse");

    // PMOS body diode conducts Drain (3) -> Source (2), bridged through a series fuse.
    h.connect(&r1, "1", &fuse, "1");
    h.connect(&fuse, "2", &pmos, "3");
    h.connect(&pmos, "2", &r2, "1");
    h.label_pin(&r1, "1", "V_IN");
    h.label_pin(&r2, "1", "V_SYS");
    let n1 = h.promote_pin(&r1, "1");
    let n2 = h.promote_pin(&r2, "1");
    h.set_net_voltage_vs_earth(n1, "5");
    h.set_net_voltage_vs_earth(n2, "5");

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
    h.mark_dnp(&pmos, true);
    let dnp = erc::run(h.session.project().unwrap(), h.session.revision());
    assert_eq!(dnp.back_feed().unwrap().total_findings, 0);
}

#[test]
fn missing_voltage_and_no_transit_through_third_rail() {
    let mut h = Harness::new();
    h.register_source("src", "Rail");
    let a = h.place_part("src", "U1", "R_A");
    let b = h.place_part("src", "U2", "R_B");
    let c = h.place_part("src", "U3", "R_C");
    let d1 = h.place_bundled("diode");
    let d2 = h.place_bundled("diode");

    h.connect(&a, "1", &d1, "2");
    h.connect(&d1, "1", &b, "1");
    h.connect(&b, "1", &d2, "2");
    h.connect(&d2, "1", &c, "1");
    h.label_pin(&a, "1", "R_A");
    h.label_pin(&b, "1", "R_B");
    h.label_pin(&c, "1", "R_C");
    let na = h.promote_pin(&a, "1");
    let nb = h.promote_pin(&b, "1");
    h.set_net_voltage_vs_earth(na, "5");
    h.set_net_voltage_vs_earth(nb, "5");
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

#[test]
fn side_loop_does_not_qualify_a_fuse_path_or_hide_a_real_alternative() {
    let mut h = Harness::new();
    h.register_source("src", "Rail");
    let a = h.place_part("src", "U1", "R_A");
    let b = h.place_part("src", "U2", "R_B");
    h.label_pin(&a, "1", "R_A");
    h.label_pin(&b, "1", "R_B");
    // A -- X -- B is passive. X -> Y -> X is a diode detour, not back-feed.
    for (kind, from, to) in [("fuse", "R_A", "X"), ("fuse", "X", "R_B"), ("diode", "X", "Y"), ("diode", "Y", "X")] {
        let part = h.place_bundled(kind);
        h.label_pin(&part, "2", from);
        h.label_pin(&part, "1", to);
    }
    let alternate = h.place_bundled("diode");
    h.label_pin(&alternate, "2", "R_A");
    h.label_pin(&alternate, "1", "Z");
    let bridge = h.place_bundled("fuse");
    h.label_pin(&bridge, "2", "Z");
    h.label_pin(&bridge, "1", "Y");
    h.mark_dnp(&alternate, true);
    let na = h.promote_pin(&a, "1");
    let nb = h.promote_pin(&b, "1");
    h.set_net_voltage_vs_earth(na, "5");
    h.set_net_voltage_vs_earth(nb, "5");
    let passive = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((passive.total_findings, passive.total_not_checked), (0, 0));

    // A-X-Y reaches (Y, diode) first but cannot return via X. A-Z-Y can.
    h.mark_dnp(&alternate, false);
    let active = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((active.total_findings, active.total_not_checked), (1, 0));
    let finding = &active.findings[0];
    assert_eq!(finding.from_rail.name, "R_A");
    assert_eq!(finding.to_rail.name, "R_B");
    assert_eq!(finding.path.iter().map(|hop| hop.kind).collect::<Vec<_>>(), ["diode", "fuse", "diode", "fuse"]);
}

#[test]
fn back_feed_stops_at_eight_hops_and_keeps_the_first_shortest_path() {
    let mut h = Harness::new();
    h.register_source("src", "Rail");
    let a = h.place_part("src", "U1", "Input");
    let b = h.place_part("src", "U2", "Output");
    h.label_pin(&a, "1", "N0");
    h.label_pin(&b, "1", "N9");
    for idx in 0..9 {
        let part = h.place_bundled(if idx == 0 { "diode" } else { "fuse" });
        h.label_pin(&part, "2", &format!("N{idx}"));
        h.label_pin(&part, "1", &format!("N{}", idx + 1));
    }
    let shortcut = h.place_bundled("fuse");
    h.label_pin(&shortcut, "1", "N7");
    h.label_pin(&shortcut, "2", "N9");
    h.mark_dnp(&shortcut, true);
    let direct = h.place_bundled("diode");
    let parallel = h.place_bundled("diode");
    for part in [&direct, &parallel] {
        h.label_pin(part, "2", "N0");
        h.label_pin(part, "1", "N9");
        h.mark_dnp(part, true);
    }
    let na = h.promote_pin(&a, "1");
    let nb = h.promote_pin(&b, "1");
    h.set_net_voltage_vs_earth(na, "5");
    h.set_net_voltage_vs_earth(nb, "5");
    let nine = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((nine.total_findings, nine.total_not_checked), (0, 0));
    h.mark_dnp(&shortcut, false);
    let eight = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!(eight.total_findings, 1);
    assert_eq!(eight.findings[0].path.len(), 8);
    h.mark_dnp(&direct, false);
    h.mark_dnp(&parallel, false);
    let shortest = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!(shortest.total_findings, 1);
    assert_eq!(shortest.findings[0].path.len(), 1);
    assert_eq!(shortest.findings[0].appearances[0].symbol, direct);
}

#[test]
fn opposing_diodes_and_pure_fuse_emit_zero_back_feed_findings() {
    let mut h = Harness::new();
    h.register_source("src", "Rail");
    let a = h.place_part("src", "U1", "R_A");
    let b = h.place_part("src", "U2", "R_B");
    let c = h.place_part("src", "U3", "R_C");
    let d1 = h.place_bundled("diode");
    let d2 = h.place_bundled("diode");
    let fuse = h.place_bundled("fuse");

    // Common-cathode opposing diodes between R_A and R_B: no directed conduction path either way.
    h.connect(&a, "1", &d1, "2");
    h.connect(&d1, "1", &d2, "1");
    h.connect(&d2, "2", &b, "1");

    // Pure series fuse between R_B and R_C without a diode: not a diode/body-diode back-feed path.
    h.connect(&b, "1", &fuse, "1");
    h.connect(&fuse, "2", &c, "1");

    h.label_pin(&a, "1", "R_A");
    h.label_pin(&b, "1", "R_B");
    h.label_pin(&c, "1", "R_C");
    let na = h.promote_pin(&a, "1");
    let nb = h.promote_pin(&b, "1");
    let nc = h.promote_pin(&c, "1");
    h.set_net_voltage_vs_earth(na, "5");
    h.set_net_voltage_vs_earth(nb, "5");
    h.set_net_voltage_vs_earth(nc, "5");

    let report = erc::run(h.session.project().unwrap(), h.session.revision());
    let bf = report.back_feed().unwrap();
    assert_eq!(bf.total_findings, 0);
    assert_eq!(bf.total_not_checked, 0);
}
