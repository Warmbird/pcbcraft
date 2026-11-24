use super::*;
use crate::{
    DRAW_WIRE, PLACE_RESISTOR, PLACE_SYMBOL, Session,
    erc::{self, RUN},
    net_labels::ADD,
    schematic::{GRID_NM as G, Terminal},
    sheets::CREATE_SHEET,
};
use serde_json::{Value, json};

/// Exercise catalog validation and revision checks for every fixture edit.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// A new in-memory project built through the shared command path.
fn session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s
}

/// Place a starter resistor on `sheet` and return its first terminal.
fn resistor(s: &mut Session, sheet: SheetTarget, x: i64) -> Terminal {
    apply(s, PLACE_RESISTOR, json!({"sheet":sheet.id(),"x_nm":x,"y_nm":0}));
    s.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().terminals()[0]
}

/// Place a text label at `at` on `sheet` and return its endpoint and identity.
fn label(s: &mut Session, sheet: SheetTarget, name: &str, style: &str, at: Point) -> (Value, String) {
    apply(s, ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    let label = s.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().clone();
    (label.inspect()["endpoint"].clone(), label.object_id())
}

/// Draw one wire between two endpoints on `sheet`.
fn wire(s: &mut Session, sheet: SheetTarget, from: &Value, to: &Value) {
    apply(s, DRAW_WIRE, json!({"sheet":sheet.id(),"from":from,"to":to,"bends":[]}));
}

fn point(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Label SDA wired to label I2C_DATA: one warning that lists both names with their sheet,
/// object and position, and the name connectivity resolved for the net.
#[test]
fn two_labels_wired_together_give_one_warning_with_both_names_and_positions() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let (sda_end, sda) = label(&mut s, sheet, "SDA", "local", point(0, 0));
    let (i2c_end, i2c) = label(&mut s, sheet, "I2C_DATA", "local", point(10 * G, 0));
    wire(&mut s, sheet, &sda_end, &i2c_end);
    let report = s.project().unwrap().check_net_names();
    assert_eq!(report.total_findings, 1);
    assert!(!report.truncated);
    let finding = &report.findings[0];
    assert_eq!(finding.rule, MULTIPLE_NAMES);
    assert_eq!(finding.severity, "warning");
    assert_eq!(finding.key, "multiple_net_names/I2C_DATA");
    assert_eq!(finding.net, "I2C_DATA");
    assert_eq!(finding.resolved_name, "I2C_DATA", "bytewise smallest name, as the Net Inspector shows it");
    assert_eq!(finding.resolution, RESOLUTION);
    assert_eq!(finding.total_names, 2);
    let listed = finding
        .names
        .iter()
        .map(|name| {
            assert_eq!(name.total_placements, 1);
            let at = &name.placements[0];
            assert_eq!(at.source, Source::Local);
            assert_eq!(at.sheet, sheet);
            (name.name.as_str(), at.object.as_str(), at.at)
        })
        .collect::<Vec<_>>();
    assert_eq!(listed, [("I2C_DATA", i2c.as_str(), point(10 * G, 0)), ("SDA", sda.as_str(), point(0, 0))]);
}

/// The ERC run carries the rule after no-connect, with the same findings as the direct check,
/// and running it leaves the resolved net name exactly as it was.
#[test]
fn the_erc_run_reports_the_rule_and_leaves_the_resolved_name_alone() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let (a, _) = label(&mut s, sheet, "SDA", "local", point(0, 0));
    let (b, _) = label(&mut s, sheet, "I2C_DATA", "global", point(10 * G, 0));
    wire(&mut s, sheet, &a, &b);
    let names = |s: &Session| {
        let graph = s.project().unwrap().connectivity();
        (0..graph.nets.len()).map(|index| (graph.net_name(index), graph.net_names(index).to_vec())).collect::<Vec<_>>()
    };
    let before = names(&s);
    assert!(before.iter().any(|(name, all)| name == "I2C_DATA" && all.len() == 2), "{before:?}");
    let ran = s.execute(RUN, &json!({})).unwrap();
    let rules = ran["erc_report"]["rules"].as_array().unwrap();
    assert_eq!(rules.iter().map(|rule| rule["rule"].as_str().unwrap()).collect::<Vec<_>>(), ["no_connect", "net_names", "label_names"]);
    assert_eq!(rules[1]["title"], erc::NET_NAMES.title);
    assert_eq!(rules[1]["total_findings"], 1);
    assert_eq!(rules[1]["result"]["net_names"], serde_json::to_value(s.project().unwrap().check_net_names()).unwrap());
    assert_eq!(rules[1]["result"]["net_names"]["findings"][0]["names"][1]["placements"][0]["source"], "local");
    assert_eq!(rules[1]["result"]["net_names"]["findings"][0]["names"][0]["placements"][0]["source"], "global");
    let (report, _) = s.erc_report().unwrap();
    assert_eq!(report.net_names().unwrap().total_findings, 1);
    assert_eq!(names(&s), before);
}

/// One name, repeated names and unconnected labels with different names are not conflicts.
#[test]
fn one_name_per_net_is_not_reported() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let (a, _) = label(&mut s, sheet, "SDA", "local", point(0, 0));
    let (b, _) = label(&mut s, sheet, "SDA", "local", point(10 * G, 0));
    wire(&mut s, sheet, &a, &b);
    label(&mut s, sheet, "SCL", "local", point(0, 10 * G));
    label(&mut s, sheet, "I2C_CLOCK", "global", point(20 * G, 10 * G));
    let report = s.project().unwrap().check_net_names();
    assert_eq!(report.total_findings, 0);
    assert!(report.findings.is_empty());
    assert!(!report.truncated);
}

/// A power symbol's Value is an authored name: GND joined to a label AGND is reported, and
/// the power placement names the symbol to select.
#[test]
fn a_power_symbol_and_a_different_label_on_one_net_are_reported() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let pin = resistor(&mut s, sheet, 0);
    let at = s.project().unwrap().for_sheet(sheet).unwrap().terminal_position(pin).unwrap();
    let definition = s.libraries().latest_symbol("power", "gnd").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"library":"power","definition":"gnd","definition_revision":definition.revision(),"definition_digest":digest,"x_nm":at.x_nm,"y_nm":at.y_nm}),
    );
    label(&mut s, sheet, "AGND", "local", at);
    let p = s.project().unwrap();
    let power = p.symbols().last().unwrap().id();
    let report = p.check_net_names();
    assert_eq!(report.total_findings, 1);
    let names = &report.findings[0].names;
    assert_eq!(names.iter().map(|name| name.name.as_str()).collect::<Vec<_>>(), ["AGND", "GND"]);
    assert_eq!(names[1].placements[0].source, Source::Power);
    assert_eq!(names[1].placements[0].object, power);
    assert_eq!(names[1].placements[0].at, at);
    assert_eq!(report.findings[0].resolved_name, "AGND");
}

/// The same conflict on two sheets is two nets: each gets its own finding and its own key,
/// taken from the net's qualified display name, and each placement keeps its sheet.
#[test]
fn equal_conflicts_on_two_sheets_have_distinct_keys() {
    let mut s = session();
    let root = s.project().unwrap().sheet_target();
    apply(&mut s, crate::sheets::RENAME_SHEET, json!({"sheet":root.id(),"name":"Root"}));
    apply(&mut s, CREATE_SHEET, json!({"name":"Second"}));
    let sheets = s.project().unwrap().sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
    for sheet in &sheets {
        let (a, _) = label(&mut s, *sheet, "SDA", "local", point(0, 0));
        let (b, _) = label(&mut s, *sheet, "I2C_DATA", "local", point(10 * G, 0));
        wire(&mut s, *sheet, &a, &b);
    }
    let report = s.project().unwrap().check_net_names();
    assert_eq!(report.total_findings, 2);
    let ran = s.execute(RUN, &json!({})).unwrap();
    let wire = ran["erc_report"]["rules"][1]["result"]["net_names"]["findings"].as_array().unwrap();
    let keys = wire.iter().map(|finding| finding["key"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(keys, ["multiple_net_names/Root%3A%3AI2C_DATA", "multiple_net_names/Second%3A%3AI2C_DATA"], "qualified keys escape separators");
    for finding in &report.findings {
        let on = finding.names.iter().flat_map(|name| &name.placements).map(|at| at.sheet).collect::<Vec<_>>();
        assert_eq!(on.len(), 2);
        assert_eq!(on[0], on[1], "each net lives on one sheet");
        assert_eq!(finding.resolved_name, "I2C_DATA");
        assert_ne!(finding.net, "I2C_DATA", "colliding display names are qualified");
    }
}

/// Placements are listed up to the bound and still counted exactly. Sixteen drawings of one
/// name are all listed; the seventeenth is counted but cut, and the report says so.
#[test]
fn placements_beyond_the_bound_are_counted_and_marked_truncated() {
    for (count, cut) in [(MAX_PLACEMENTS, false), (MAX_PLACEMENTS + 1, true)] {
        let mut s = session();
        let sheet = s.project().unwrap().sheet_target();
        let (first, _) = label(&mut s, sheet, "SDA", "local", point(0, 0));
        for index in 1..count {
            label(&mut s, sheet, "SDA", "local", point(0, i64::try_from(index).unwrap() * 10 * G));
        }
        let (other, _) = label(&mut s, sheet, "I2C_DATA", "local", point(-10 * G, 0));
        wire(&mut s, sheet, &first, &other);
        let report = s.project().unwrap().check_net_names();
        assert_eq!(report.total_findings, 1);
        let sda = &report.findings[0].names[1];
        assert_eq!(sda.name, "SDA");
        assert_eq!(sda.total_placements, count);
        assert_eq!(sda.placements.len(), MAX_PLACEMENTS);
        assert_eq!(report.truncated, cut, "{count} placements");
    }
}
