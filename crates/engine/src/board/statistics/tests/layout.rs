use super::*;
use crate::{
    board::{definition, drc::Kind, fill, rules, track::copper_stack, zones},
    net_classes,
    nets::{Anchor, AnchorKind, ClassTarget},
    persistence::encode_documents,
};
use std::sync::Arc;
use uuid::Uuid;

fn edit(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

fn assign(s: &mut Session, index: usize, classes: &[Uuid]) {
    let project = s.project().unwrap();
    let anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: project.id,
        scope: project.net_scope(),
        occurrence: Uuid::nil(),
        object: project.symbols()[index].component,
        terminal: "1".into(),
    };
    edit(s, crate::nets::SET_CLASSES, json!({"target":ClassTarget::Derived{anchor},"classes":classes}));
}

fn class(s: &mut Session, name: &str, rules: Value) -> Uuid {
    edit(s, net_classes::CREATE, json!({"name":name,"rules":rules}));
    view(s).net_class_names().find(|(_, label)| *label == name).unwrap().0
}

/// Ten front and four back placements. Four copper layers allow real blind vias.
fn two_sides() -> Session {
    two_sides_with_back_part("resistor-0402")
}

fn two_sides_with_back_part(back: &str) -> Session {
    let mut s = bare();
    for i in 0..14 {
        let part = definition::basic_components(if i < 10 { "resistor-0402" } else { back }).unwrap();
        edit(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":(i%2)*10*MM,"y_nm":(i/2)*10*MM}));
        let component = s.project().unwrap().symbols().last().unwrap().component_id();
        edit(
            &mut s,
            crate::ASSIGN_FOOTPRINT,
            json!({"component":component,"library":part.library,"definition":part.id,
            "definition_revision":part.revision,"mapping":{"1":"2","2":"1"}}),
        );
        let side = if i < 10 { "front" } else { "back" };
        edit(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":(i%5)*4*MM,"y_nm":(i/5)*5*MM,"side":side}));
    }
    for i in [0, 2] {
        let symbols = s.project().unwrap().symbols();
        let params = json!({"from":{"symbol":symbols[i].id(),"terminal":"1"},"to":{"symbol":symbols[i+1].id(),"terminal":"1"}});
        edit(&mut s, crate::CONNECT_PINS, params);
    }
    edit(&mut s, crate::INITIALIZE_UPDATE_BASELINE, json!({}));
    let power = class(&mut s, "POWER", json!({"preferred_track_width_nm":500_000}));
    assign(&mut s, 0, &[power]);
    outline(&mut s);
    for i in 0..6 {
        via(&mut s, i * 3, 20, 600_000, 300_000);
    }
    let stack = copper_stack(s.project().unwrap());
    for x in [0, 5] {
        edit(&mut s, ADD_VIA, json!({"at":{"x_nm":x*MM,"y_nm":25*MM},"span":{"start":stack[1],"end":stack[0]}}));
    }
    let board = view(&s).target.board;
    let pad = json!({"kind":"pad","footprint":view(&s).footprints().next().unwrap().id,"pad":"1"});
    let via = json!({"kind":"via","via":view(&s).vias().iter().find(|via| via.span.is_none()).unwrap().id});
    for (target, purpose, sides) in [(&pad, "assembly", "top"), (&via, "assembly", "both"), (&via, "fabrication", "bottom")] {
        edit(&mut s, SET_TEST_POINT, json!({"board":board,"target":target,"purpose":purpose,"sides":sides}));
    }
    s
}

#[test]
fn both_sides_layer_pairs_and_power_open_match_the_design_check() {
    let mut s = two_sides();
    let board = view(&s);
    let check = board.check_design(rules::Values::default());
    let opens: Vec<_> = check.violations.iter().filter(|v| v.kind == Kind::Unconnected).collect();
    assert_eq!(opens.len(), 2);
    let report = s.board_statistics(board.target).unwrap();
    let layout = &report.layout;
    assert_eq!((report.counts.surface_pads, report.counts.through_pads, report.counts.test_points), (28, 0, 2));
    for (side, count, tests) in [(&layout.front_density, 10, 2), (&layout.back_density, 4, 1)] {
        assert_eq!((side.parts, side.test_points), (count, tests));
        let area = count as f64 * 2_150_000. * 1_100_000.;
        assert_eq!(side.part_area_nm2.value, Some(area));
        assert!((side.board_percent.value.unwrap() - 100. * area / 1.2e15).abs() < 1e-9);
    }
    let pairs = layout.vias_by_span.value.as_ref().unwrap();
    use crate::board::setup::via_types::Kind::{Blind, Through};
    assert_eq!(pairs.iter().map(|v| (v.first, v.last, v.kind, v.count)).collect::<Vec<_>>(), [(1, 2, Blind, 2), (1, 4, Through, 6)]);
    let groups = layout.unrouted_by_class.value.as_ref().unwrap();
    assert_eq!(groups.len(), 2);
    let power = groups.iter().find(|row| row.class_name.as_deref() == Some("POWER")).unwrap();
    assert_eq!(power.track_width_nm.value, Some(500_000));
    assert!(power.connections[0].terminals.iter().any(|end| end.component == s.project().unwrap().symbols()[0].component));
    for group in groups {
        assert_eq!((group.count, group.connections.len()), (1, 1));
        let open = &group.connections[0];
        let finding = opens.iter().find(|v| v.items == open.pads).unwrap();
        let mut terminals = open.terminals.clone();
        terminals.sort();
        assert_eq!(finding.nets[0].terminals, terminals);
        assert_eq!(finding.nets[0].net, open.net);
        assert_eq!(Some(&finding.nets[0].name), open.name.as_ref());
    }
    let target = board.target;
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let captured = s.statistics_source(target).unwrap().derive().unwrap();
    assert_eq!(captured.statistics, report);
    for format in FORMATS {
        let file = captured.file(&s, format).unwrap();
        assert_eq!(file, s.statistics_file(target, format).unwrap());
        for _ in 0..2 {
            let reply = s.execute(STATISTICS, &json!({"format":format})).unwrap();
            assert_eq!(reply["file"]["contents"], file.1);
            assert_eq!(reply["statistics"]["unrouted_by_class"]["value"], json!(groups));
        }
        if format == "csv" {
            assert!(file.1.contains(&format!("Unrouted,Unrouted: POWER at 0.500000 mm [{}],1,", power.class.unwrap())));
            assert!(file.1.contains(&power.connections[0].label()));
            assert!(file.1.contains("Vias by span,Blind vias L1–L2,2,"));
        }
    }
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(captured.file(&s, "csv").is_err());
    assert_eq!(view(&s).vias().iter().filter(|v| v.test_points.fabrication.is_some()).count(), 0);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// Compare actual pads, net and terminals, not just the number of findings. These fixtures
/// have no class overlap, so each edge should consume exactly one DRC finding.
fn check_pour_edges(s: &Session, stats: &Statistics) -> usize {
    let board = view(s);
    let check = board.check_design(board.effective_rules().values);
    let mut opens: Vec<_> = check.violations.iter().filter(|v| v.kind == Kind::Unconnected).collect();
    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(256) {}
    let live = job.take_report().unwrap();
    assert_eq!(live.violations.iter().filter(|v| v.kind == Kind::Unconnected).collect::<Vec<_>>(), opens);
    let count = opens.len();
    for group in stats.layout.unrouted_by_class.value.as_ref().unwrap() {
        assert_eq!(group.count, group.connections.len());
        for connection in &group.connections {
            let index = opens.iter().position(|v| v.items == connection.pads).unwrap();
            let finding = opens.swap_remove(index);
            let mut terminals = connection.terminals.clone();
            terminals.sort();
            assert_eq!(finding.nets[0].terminals, terminals);
            assert_eq!(finding.nets[0].net, connection.net);
        }
    }
    assert!(opens.is_empty());
    count
}

/// A zero-zone refill joins the two terminals through an overlapping third pad. Only
/// a board with routed copper (here a distant via) uses those islands for airwires.
#[test]
fn zero_zone_refill_matches_live_and_headless_checks() {
    for routed in [false, true] {
        let (mut s, _) = crate::board::ratsnest::tests::resistor_net(vec![(0, -550_000), (0, 550_000)], Some((0, 0)));
        if routed {
            via(&mut s, 0, 15, 600_000, 300_000);
        }
        let board = view(&s);
        assert_eq!(board.ratsnest().unwrap().lines.len(), 1);
        let fill = board.fill_for_check().unwrap();
        assert!(fill.zones.is_empty());
        assert!(board.ratsnest_with_copper(&fill.copper).unwrap().lines.is_empty());
        let captured = s.statistics_source(board.target).unwrap().derive().unwrap();
        assert_eq!(check_pour_edges(&s, &captured.statistics), usize::from(!routed));
        assert_eq!(report(&mut s)["unrouted_by_class"], json!(captured.statistics.layout.unrouted_by_class));
    }
}

#[test]
fn cold_command_and_dialog_match_design_check_and_warm_files() {
    for command_first in [true, false] {
        let mut s = fill::tests::fixture(zones::Connection::Solid, 0);
        let target = view(&s).target;
        let revision = s.revision();
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let unfilled = view(&s).ratsnest().unwrap().lines.len();
        let mut input = s.statistics_source(target).unwrap();
        assert!(view(&s).filled_zones().is_none(), "capture must not calculate a pour");
        let command = |s: &mut Session| s.execute(STATISTICS, &json!({"format":"json"})).unwrap();
        let (first, captured) = if command_first {
            (command(&mut s), input.derive().unwrap())
        } else {
            let captured = input.derive().unwrap();
            (command(&mut s), captured)
        };
        let files = FORMATS.map(|format| captured.file(&s, format).unwrap());
        assert!(view(&s).filled_zones().unwrap().is_ok());
        assert!(check_pour_edges(&s, &captured.statistics) < unfilled);
        let warm = s.statistics_source(target).unwrap().derive().unwrap();
        assert_eq!(captured.statistics, warm.statistics);
        assert_eq!(command(&mut s), first);
        for (format, file) in FORMATS.into_iter().zip(files) {
            assert_eq!(warm.file(&s, format).unwrap(), file);
            assert_eq!(s.statistics_file(target, format).unwrap(), file);
            let params = json!({"format":format});
            let reply = s.execute(STATISTICS, &params).unwrap();
            assert_eq!(reply["file"]["contents"], file.1);
            assert_eq!(s.statistics_job(&params).unwrap().reply().unwrap(), reply);
        }
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        s.unfill_zones(&json!({})).unwrap();
        assert!(captured.file(&s, "csv").is_err());
    }
}

#[test]
fn removed_and_failed_pours_do_not_connect_pads_or_restart_filling() {
    for removed in [true, false] {
        let s = fill::tests::fixture(zones::Connection::Solid, 0);
        let target = view(&s).target;
        let unfilled = view(&s).ratsnest().unwrap().lines.len();
        if removed {
            s.unfill_zones(&json!({})).unwrap();
        } else {
            let job = s.prepare_zone_fill(target, false).unwrap();
            assert!(s.fail_zone_fill(job.source(), "Fill worker failed".into()));
        }
        let mut input = s.statistics_source(target).unwrap();
        assert!(input.browser_request().is_none());
        let report = input.derive().unwrap();
        assert_eq!(report.statistics, s.board_statistics(target).unwrap());
        assert_eq!(check_pour_edges(&s, &report.statistics), unfilled);
        if removed {
            assert!(!view(&s).zone_fill_enabled());
            assert!(view(&s).filled_zones().is_none());
        } else {
            assert_eq!(view(&s).filled_zones().unwrap().unwrap_err(), "Fill worker failed");
        }
    }
}

#[test]
fn browser_statistics_uses_the_isolated_pour_and_rejects_a_replaced_slot() {
    let s = fill::tests::fixture(zones::Connection::Solid, 0);
    let target = view(&s).target;
    let unfilled = view(&s).ratsnest().unwrap().lines.len();
    let mut input = s.statistics_source(target).unwrap();
    let request = input.browser_request().unwrap().unwrap();
    let response = fill::worker::execute(&request);
    input.browser_response(&response).unwrap();
    let report = input.derive().unwrap();
    assert!(check_pour_edges(&s, &report.statistics) < unfilled);
    assert_eq!(report.statistics, s.board_statistics(target).unwrap());
    s.prepare_zone_fill(target, true).unwrap();
    assert!(report.file(&s, "json").is_err());
    let mut obsolete = s.statistics_source(target).unwrap();
    obsolete.browser_request().unwrap().unwrap();
    s.prepare_zone_fill(target, true).unwrap();
    assert!(obsolete.browser_response(&response).is_err());
    assert!(view(&s).filled_zones().is_none());
}

#[test]
fn crossing_courtyard_or_body_invalidates_only_its_side() {
    use crate::library_graphics::{Fill, Geometry, Graphic};
    use definition::GraphicPurpose::{Courtyard, Fabrication};

    let mut s = two_sides_with_back_part("resistor-0603");
    let original = s.snapshot().unwrap();
    let back = report(&mut s)["back_density"].clone();
    assert!(back["board_percent"]["value"].as_f64().unwrap() > 0.);
    for purpose in [Courtyard, Fabrication] {
        let mut project = original.clone();
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let first = &board.footprints()[0];
        let id = first.id;
        let key = first.key().unwrap();
        let part = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        // Nonzero signed area, but not a simple ring. A bad courtyard must not fall back to the body.
        part.graphics.retain(|g| purpose == Courtyard && g.purpose == Fabrication);
        let points = [(0, 0), (4, 4), (0, 4), (2, 0)].map(|(x, y)| Point { x_nm: x * MM, y_nm: y * MM });
        let graphic = Graphic { geometry: Geometry::Polyline { points: points.into(), closed: true }, stroke_nm: 1_000, fill: Fill::None };
        graphic.validate(10 * MM).unwrap();
        part.artwork = vec![definition::Artwork::new(purpose, graphic)];
        s.open_snapshot(project);
        let got = report(&mut s);
        let front = &got["front_density"];
        assert_eq!(front["parts"], 10);
        assert_eq!(got["back_density"], back);
        for key in ["part_area_nm2", "board_percent"] {
            assert_eq!(front[key], json!({"value":null,"unavailable":format!("footprint-{id}: outline is degenerate or self-intersecting")}));
        }
    }
}

#[test]
fn pads_only_ratsnest_does_not_bypass_design_check_geometry() {
    use crate::board::{post_machining::Operation, user_artwork::LocalSide};

    let mut s = routed_fixture();
    let mut project = s.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let key = board.footprints()[0].key().unwrap();
    let part = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    part.format = definition::USER_ARTWORK_FORMAT.into();
    part.non_plated_holes.push(definition::CircularNpth {
        center: Point { x_nm: 2 * MM, y_nm: 2 * MM },
        diameter_nm: 400_000,
        machining: vec![Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: MM, depth_nm: 300_000 }],
        finished_hole: None,
    });
    s.open_snapshot(project);
    assert!(!view(&s).ratsnest().unwrap().lines.is_empty());
    let got = report(&mut s);
    let reason = got["unrouted_by_class"]["unavailable"].as_str().unwrap();
    assert!(reason.contains("every copper and dielectric"));
    assert_eq!(s.check_design(&json!({})), Err(CommandError::Unavailable(reason.into())));
    assert_eq!(got["unrouted_by_class"]["value"], Value::Null);
    assert_eq!(got["front_density"]["parts"], 3);
    let target = view(&s).target;
    let csv = s.statistics_file(target, "csv").unwrap().1;
    assert!(csv.lines().any(|line| line.starts_with("Unrouted,Unrouted connections,") && line.contains(reason)));
    let file: Value = serde_json::from_str(&s.statistics_file(target, "json").unwrap().1).unwrap();
    assert_eq!(file["statistics"]["unrouted_by_class"], got["unrouted_by_class"]);
}

#[test]
fn equal_width_classes_keep_distinct_labels_in_the_dialog_and_csv() {
    let mut s = two_sides();
    let first = class(&mut s, "Signal", json!({}));
    edit(&mut s, net_classes::CREATE, json!({"name":"Signal","rules":{}}));
    let second = view(&s).net_class_names().find(|&(id, name)| name == "Signal" && id != first).unwrap().0;
    let named = class(&mut s, "Unclassified", json!({}));
    assign(&mut s, 0, &[first, second, named]);
    let target = view(&s).target;
    let stats = s.board_statistics(target).unwrap();
    let rows: Vec<_> = stats.rows().into_iter().filter(|row| row.section == "Unrouted").collect();
    let groups = stats.layout.unrouted_by_class.value.as_ref().unwrap();
    let csv = s.statistics_file(target, "csv").unwrap().1;
    assert_eq!((rows.len(), groups.len()), (4, 4));
    for (id, name) in [(Some(first), "Signal"), (Some(second), "Signal"), (Some(named), "Unclassified"), (None, "Unclassified")] {
        let index = groups.iter().position(|group| group.class == id).unwrap();
        let suffix = id.map_or_else(String::new, |id| format!(" [{id}]"));
        let label = format!("Unrouted: {name} at 0.250000 mm{suffix}");
        assert_eq!(rows[index].label, label);
        assert!(csv.contains(&format!("Unrouted,{label},1,")));
    }
}

#[test]
fn multiple_widths_and_conflicts_keep_their_connections() {
    let mut s = two_sides();
    let common = class(&mut s, "Common", json!({}));
    let power = view(&s).net_class_names().find(|(_, name)| *name == "POWER").unwrap().0;
    assign(&mut s, 0, &[common, power]);
    assign(&mut s, 2, &[common]);
    let groups = report(&mut s)["unrouted_by_class"]["value"].as_array().unwrap().clone();
    let widths: Vec<_> =
        groups.iter().filter(|row| row["class"] == json!(common)).map(|row| row["track_width_nm"]["value"].as_i64().unwrap()).collect();
    assert_eq!(widths, [250_000, 500_000]);
    let conflict = class(&mut s, "Other", json!({"preferred_track_width_nm":600_000}));
    assign(&mut s, 0, &[power, conflict]);
    let got = report(&mut s);
    let row = got["unrouted_by_class"]["value"].as_array().unwrap().iter().find(|row| row["class"] == json!(power)).unwrap();
    assert!(row["track_width_nm"]["unavailable"].is_string());
    assert_eq!(row["count"], 1);
}

#[test]
fn routing_the_last_edge_leaves_an_empty_section() {
    let mut s = crate::board::ratsnest::tests::fixture();
    edit(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    edit(&mut s, crate::INITIALIZE_UPDATE_BASELINE, json!({}));
    let front = copper_layers(&s)[0];
    let lines = view(&s).ratsnest().unwrap().lines;
    assert_eq!(lines.len(), 2);
    for (edge, y_nm) in lines.into_iter().zip([0, 4 * MM]) {
        let (a, b) = (edge.from.position, edge.to.position);
        let points = [a, Point { y_nm, ..a }, Point { y_nm, ..b }, b];
        crate::board::track::tests::route(&mut s, front, &points).unwrap();
    }
    assert!(view(&s).ratsnest().unwrap().lines.is_empty());
    assert_eq!(report(&mut s)["unrouted_by_class"], json!({"value":[]}));
    assert!(s.statistics_file(view(&s).target, "csv").unwrap().1.contains("Unrouted,Unrouted connections,0,"));
}

#[test]
fn buried_span_and_empty_section_survive_export() {
    let mut s = bare();
    let stack = copper_stack(s.project().unwrap());
    edit(&mut s, ADD_VIA, json!({"at":{"x_nm":0,"y_nm":0},"span":{"start":stack[1],"end":stack[2]}}));
    let got = report(&mut s);
    let span = &got["vias_by_span"]["value"][0];
    assert_eq!(span["kind"], "buried");
    assert_eq!(span["first_layer"], json!(stack[1]));
    assert_eq!(span["last_layer"], json!(stack[2]));
    assert_eq!(got["unrouted_by_class"], json!({"value":[]}));
    assert!(got["front_density"]["board_percent"]["unavailable"].is_string());
    assert!(s.statistics_file(view(&s).target, "csv").unwrap().1.contains("Unrouted,Unrouted connections,0,"));
}
