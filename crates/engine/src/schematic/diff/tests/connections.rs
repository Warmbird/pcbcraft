use super::*;
use crate::{DELETE_WIRE, DRAW_WIRE, SheetTarget, WireEndpoint, net_labels, schematic::Point};

/// One terminal of a placed symbol on `sheet`, addressed by its logical terminal number.
fn terminal(session: &Session, sheet: SheetTarget, symbol: &str, number: &str) -> WireEndpoint {
    let projection = session.project().unwrap().for_sheet(sheet).unwrap();
    let placed = projection.symbols().iter().find(|placed| placed.id() == symbol).unwrap();
    WireEndpoint::Terminal(placed.terminals()[placed.unit_definition().pin_index(number).unwrap()])
}

/// Draw one orthogonal wire between two endpoints on `sheet` and return its wire ID.
fn draw_wire(session: &mut Session, sheet: SheetTarget, from: WireEndpoint, to: WireEndpoint) -> String {
    let projection = session.project().unwrap().for_sheet(sheet).unwrap();
    let start = projection.endpoint_position(from).unwrap();
    let end = projection.endpoint_position(to).unwrap();
    let bends = if start.x_nm != end.x_nm && start.y_nm != end.y_nm { vec![Point { x_nm: start.x_nm, y_nm: end.y_nm }] } else { vec![] };
    apply(session, DRAW_WIRE, json!({"sheet":sheet.id(),"from":from.inspect(),"to":to.inspect(),"bends":bends,"auto_heal":false}));
    session.project().unwrap().for_sheet(sheet).unwrap().wires().last().unwrap().id()
}

/// Place a net label directly on `endpoint` and return its stable command ID.
fn place_label(session: &mut Session, sheet: SheetTarget, endpoint: WireEndpoint, name: &str, style: &str) -> String {
    let at = session.project().unwrap().for_sheet(sheet).unwrap().endpoint_position(endpoint).unwrap();
    apply(session, net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    session.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().object_id()
}

/// Build a synthetic five-resistor circuit with two 3-pin named nets on non-overlapping rows:
/// - `NET_A`: R1.1, R2.2, R3.2
/// - `NET_B`: R1.2, R4.1, R5.1
///
/// Returns `(session, root_sheet, r1_id, wire_r1_1, wire_r1_2, r2_symbol, r4_symbol, r1_symbol)`.
fn two_net_fixture() -> (Session, SheetTarget, String, String, String, String, String, String) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"PinDiff","create_board":false})).unwrap();
    let sheet = session.project().unwrap().sheet_target();
    let coords = [(0, 0), (-25_400_000, 12_700_000), (-25_400_000, 25_400_000), (25_400_000, 38_100_000), (25_400_000, 50_800_000)];
    for (x_nm, y_nm) in coords {
        apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x_nm,"y_nm":y_nm}));
    }
    let symbols: Vec<String> = session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    let r1_id = session.project().unwrap().symbols()[0].component_id();
    let (r1, r2, r3, r4, r5) = (symbols[0].clone(), symbols[1].clone(), symbols[2].clone(), symbols[3].clone(), symbols[4].clone());

    let (r1_1, r1_2) = (terminal(&session, sheet, &r1, "1"), terminal(&session, sheet, &r1, "2"));
    let (r2_2, r3_2) = (terminal(&session, sheet, &r2, "2"), terminal(&session, sheet, &r3, "2"));
    let (r4_1, r5_1) = (terminal(&session, sheet, &r4, "1"), terminal(&session, sheet, &r5, "1"));

    draw_wire(&mut session, sheet, r2_2, r3_2);
    draw_wire(&mut session, sheet, r4_1, r5_1);
    let wire_a = draw_wire(&mut session, sheet, r1_1, r2_2);
    let wire_b = draw_wire(&mut session, sheet, r1_2, r4_1);
    place_label(&mut session, sheet, r3_2, "NET_A", "local");
    place_label(&mut session, sheet, r5_1, "NET_B", "local");

    (session, sheet, r1_id, wire_a, wire_b, r2, r4, r1)
}
/// Renaming, adding or deleting net labels and rerouting a wire without changing connectivity
/// produce zero part or connection differences.
#[test]
fn renaming_labels_and_rerouting_wires_report_no_differences() {
    let (mut session, sheet, _, wire_a, _, r2, _, r1) = two_net_fixture();
    let before = session.snapshot().unwrap();

    // Rename NET_A -> SIG_A.
    let label = session.project().unwrap().net_labels()[0].clone();
    apply(&mut session, net_labels::SET, json!({"id":label.object_id(),"name":"SIG_A","style":"local","x_nm":label.at.x_nm,"y_nm":label.at.y_nm}));
    let renamed = session.snapshot().unwrap();
    let diff = compare(&reopen(&before), &reopen(&renamed)).unwrap();
    assert!(diff.parts.is_empty() && diff.connections.is_empty(), "{diff:?}");
    assert_eq!(diff.to_text(), "No differences.\n");

    // Delete the label so the net reverts to a generated name; still zero differences.
    apply(&mut session, net_labels::DELETE, json!({"id":label.object_id()}));
    let unlabeled = session.snapshot().unwrap();
    let diff = compare(&reopen(&renamed), &reopen(&unlabeled)).unwrap();
    assert!(diff.parts.is_empty() && diff.connections.is_empty(), "{diff:?}");

    // Re-add a label with another name; still zero differences.
    let r3 = session.project().unwrap().symbols()[2].id();
    let r3_2 = terminal(&session, sheet, &r3, "2");
    place_label(&mut session, sheet, r3_2, "CLK_IN", "local");
    let relabeled = session.snapshot().unwrap();
    let diff = compare(&reopen(&unlabeled), &reopen(&relabeled)).unwrap();
    assert!(diff.parts.is_empty() && diff.connections.is_empty(), "{diff:?}");

    // Reroute wire_a with a detour bend between the exact same terminals; still zero differences.
    apply(&mut session, DELETE_WIRE, json!({"wire":wire_a}));
    let (r1_1, r2_2) = (terminal(&session, sheet, &r1, "1"), terminal(&session, sheet, &r2, "2"));
    let start = session.project().unwrap().for_sheet(sheet).unwrap().endpoint_position(r1_1).unwrap();
    let end = session.project().unwrap().for_sheet(sheet).unwrap().endpoint_position(r2_2).unwrap();
    apply(
        &mut session,
        DRAW_WIRE,
        json!({"sheet":sheet.id(),"from":r1_1.inspect(),"to":r2_2.inspect(),"bends":[
            {"x_nm":start.x_nm,"y_nm":start.y_nm - 12_700_000},
            {"x_nm":end.x_nm,"y_nm":start.y_nm - 12_700_000},
        ],"auto_heal":false}),
    );
    let rerouted = session.snapshot().unwrap();
    let diff = compare(&reopen(&relabeled), &reopen(&rerouted)).unwrap();
    assert!(diff.parts.is_empty() && diff.connections.is_empty(), "{diff:?}");
}

#[test]
fn named_pin_swaps_and_open_pins_survive_save_and_reopen() {
    let (mut session, sheet, id, a, b, r2, r4, r1) = two_net_fixture();
    let before = reopen(&session.snapshot().unwrap());
    apply(&mut session, DELETE_WIRE, json!({"wire":a}));
    let open = reopen(&session.snapshot().unwrap());
    let disconnected = compare(&before, &open).unwrap();
    assert_eq!(disconnected.connections.len(), 1);
    assert_eq!(disconnected.connections[0].new, PinState::Unconnected);
    assert_eq!(compare(&open, &before).unwrap().connections[0].old, PinState::Unconnected);
    apply(&mut session, DELETE_WIRE, json!({"wire":b}));
    for (pin, symbol, other) in [("1", r4, "1"), ("2", r2, "2")] {
        let from = terminal(&session, sheet, &r1, pin);
        let to = terminal(&session, sheet, &symbol, other);
        draw_wire(&mut session, sheet, from, to);
    }
    let after = reopen(&session.snapshot().unwrap());
    let diff = compare(&before, &after).unwrap();
    let report: Value = serde_json::from_str(&diff.to_json().unwrap()).unwrap();
    assert_eq!(diff.connections.len(), 2, "{diff:?}");
    for (i, (old, new)) in [("NET_A", "NET_B"), ("NET_B", "NET_A")].into_iter().enumerate() {
        let row = &report["connections"][i];
        assert_eq!(row["component"], id);
        assert_eq!(row["terminal"], (i + 1).to_string());
        assert_eq!(row["old"]["name"], old);
        assert_eq!(row["new"]["name"], new);
        let line = diff.to_text().lines().nth(i).unwrap().to_owned();
        assert!(line.contains(old) && line.contains(new), "{line}");
    }
}

#[test]
fn revision_gains_and_loses_open_pins() {
    let project = fixture().snapshot().unwrap();
    let mut old = project.netlist().unwrap().netlist;
    let mut new = old.clone();
    new.components[0].definition.revision += 1;
    new.components[0].terminals[0].terminal = "3".into();
    new.unconnected.iter_mut().find(|t| t.terminal == "1").unwrap().terminal = "3".into();
    let mut diff = compare(&project, &project).unwrap();
    diff.compare_connections(&mut old, &mut new).unwrap();
    assert_eq!(diff.connections.len(), 2);
    assert_eq!(diff.connections[0].new, PinState::Absent);
    assert_eq!(diff.connections[1].old, PinState::Absent);
}

#[test]
fn ambiguous_pins_do_not_break_an_overlap_tie() {
    let project = two_net_fixture().0.snapshot().unwrap();
    let mut old = project.netlist().unwrap().netlist;
    for net in &mut old.nets {
        net.id = None;
    }
    let mut new = old.clone();
    let second = new.nets.pop().unwrap();
    new.nets[0].terminals.extend(second.terminals);
    // Remove one R1 pin on the new side. Counting R1 would now favor one old net.
    let removed = new.nets[0].terminals.remove(0);
    let mut diff = compare(&project, &project).unwrap();
    let candidate = || Identity { reference: "?".into(), symbol: "?".into(), pins: vec!["1".into(), "2".into()] };
    diff.ambiguous.push(PartRow::Ambiguous { component: removed.part.clone(), reason: AMBIGUOUS_REASON.into(), old: candidate(), new: candidate() });
    diff.compare_connections(&mut old, &mut new).unwrap();
    assert_eq!(diff.net_ties.len(), 1);
    assert_eq!(diff.connections.len(), 2);
    assert!(diff.connections.iter().all(|row| row.component != removed.part));
}

#[test]
fn equal_overlap_candidates_and_same_name_moves_are_distinct() {
    let project = two_net_fixture().0.snapshot().unwrap();
    let mut old = project.netlist().unwrap().netlist;
    for net in &mut old.nets {
        net.id = None;
        net.name = "BUS".into();
    }
    let mut new = old.clone();
    let (a, b) = new.nets.split_at_mut(1);
    std::mem::swap(&mut a[0].terminals[0], &mut b[0].terminals[0]);
    let mut diff = compare(&project, &project).unwrap();
    diff.compare_connections(&mut old, &mut new).unwrap();
    assert_eq!(diff.connections.len(), 2);
    assert!(diff.connections.iter().all(|p| p.old != p.new));
    assert!(diff.to_text().contains("\"BUS\" [old #0] -> \"BUS\" [new #1]"));
    new.nets.reverse();
    let mut reordered = compare(&project, &project).unwrap();
    reordered.compare_connections(&mut old, &mut new).unwrap();
    assert!(reordered.to_text().contains("\"BUS\" [old #0] -> \"BUS\" [new #0]"));
    assert!(reordered.connections.iter().all(|p| p.old != p.new));
    // A merge leaves two equally plausible predecessors for the sole new net.
    let second = new.nets.pop().unwrap();
    new.nets[0].terminals.extend(second.terminals);
    let mut merged = compare(&project, &project).unwrap();
    merged.compare_connections(&mut old, &mut new).unwrap();
    assert_eq!(merged.net_ties.len(), 1);
    assert_eq!(merged.net_ties[0].other_old.len(), 1);
    assert!(merged.to_text().contains("equal overlap"));
    assert_eq!(merged.connections.len(), 3);
}

/// In text, the ordinary part rows come first, then the pin connection rows, then one
/// Ambiguous matches section with the ambiguous parts and after them the tied net pairings,
/// so no ordinary pin row reads as an ambiguous pair's pin.
#[test]
fn text_prints_pin_rows_before_the_ambiguous_section() {
    let project = two_net_fixture().0.snapshot().unwrap();
    let mut diff = compare(&project, &project).unwrap();
    let identity =
        |reference: &str, symbol: &str| Identity { reference: reference.into(), symbol: symbol.into(), pins: vec!["1".into(), "2".into()] };
    let net = |name: &str, side, index| PinState::Net { name: name.into(), side, index };
    diff.parts.push(PartRow::Changed {
        component: "component-1".into(),
        reference: "R1".into(),
        property: "value".into(),
        label: "Value".into(),
        old: Some("10k".into()),
        new: Some("22k".into()),
    });
    diff.ambiguous.push(PartRow::Ambiguous {
        component: "component-2".into(),
        reason: "REASON".into(),
        old: identity("R2", "lib/resistor@1"),
        new: identity("C2", "lib/capacitor@1"),
    });
    diff.connections.push(ConnectionRow {
        component: "component-1".into(),
        reference: "R1".into(),
        terminal: "1".into(),
        old: net("CLK", "old", 0),
        new: PinState::Unconnected,
    });
    diff.net_ties.push(NetTie { old: net("BUS", "old", 1), new: net("BUS", "new", 1), other_old: vec![], other_new: vec![net("BUS", "new", 2)] });
    let changed = "Changed    R1       component-1    Value: 10k -> 22k\n";
    let connection = "Connection R1       component-1    Pin 1: \"CLK\" [old #0] -> (unconnected)\n";
    let ambiguous =
        "Ambiguous           component-2    old: R2 (lib/resistor@1)  new: C2 (lib/capacitor@1); REASON\n  old pins: 1, 2\n  new pins: 1, 2\n";
    let tie = "Ambiguous net pairing: \"BUS\" [old #1] -> \"BUS\" [new #1]; equal overlap: \"BUS\" [new #2]\n";
    assert_eq!(diff.to_text(), format!("{changed}{connection}Ambiguous matches:\n{ambiguous}{tie}"));
    // Without ambiguous parts, a tied pairing still gets the heading, after the pin rows.
    diff.ambiguous.clear();
    assert_eq!(diff.to_text(), format!("{changed}{connection}Ambiguous matches:\n{tie}"));
    // Without either, there is no Ambiguous matches section.
    diff.net_ties.clear();
    assert_eq!(diff.to_text(), format!("{changed}{connection}"));
    // Pin rows alone still print, with no heading.
    diff.parts.clear();
    assert_eq!(diff.to_text(), connection);
}
