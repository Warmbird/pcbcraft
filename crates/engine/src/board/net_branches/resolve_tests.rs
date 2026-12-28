//! Comprehensive tests for Net Branch sizing resolution and contact-aware queries.
use super::{
    APPLY, BranchHealth, CREATE, CandidateStatus, INSPECT, PadRef, SelectedSource,
    resolve::{
        TempRiseSource, branches_for_copper, branches_for_pad, branches_for_pad_pair, branches_for_point, copper_component_memberships,
        resolve_branch,
    },
};
use crate::{
    CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, SET_BOARD_SETUP, SET_RULES, Session,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        class_rules::ROUTE_RULES,
        power::{self, CopperClass, voltage_drop::via_barrel_capacity_bounds_a},
        rules::Values as RuleValues,
        track::{ADD_TRACKS, ADD_VIA, DELETE_TRACKS, MOVE_TRACKS},
        update::INITIALIZE_BASELINE,
        view::BoardView,
    },
    design_rules, net_classes,
    persistence::{encode_documents, test_board_path},
    schematic::Point,
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

fn run(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap()
}

fn view(s: &Session) -> BoardView<'_> {
    let p = s.project().unwrap();
    p.board_view(p.board_target().unwrap()).unwrap()
}

/// Four-pad single persistent net (`A, B, C, D`) on a configurable copper-layer board.
fn four_pad_net_fixture(copper_layers: u64) -> (Session, Uuid, Vec<(PadRef, Value, Point)>) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    for i in 0..4 {
        run(&mut s, PLACE_RESISTOR, json!({"x_nm": i * 10_000_000, "y_nm": 0}));
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|sym| (sym.id(), sym.component)).collect();
    let def = crate::board::definition::basic_components("resistor-0402").unwrap();
    for (i, (_, component)) in symbols.iter().enumerate() {
        let part = format!("component-{component}");
        run(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({
                "component": part,
                "library": def.library,
                "definition": def.id,
                "definition_revision": def.revision,
                "mapping": {"1": "1", "2": "2"}
            }),
        );
        run(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component": part, "x_nm": i * 10_000_000, "y_nm": 5_000_000}));
    }
    // Wire pin 1 of all 4 resistors into a single 4-pad persistent net.
    for pair in symbols.windows(2) {
        run(&mut s, CONNECT_PINS, json!({"from": {"symbol": pair[0].0, "terminal": "1"}, "to": {"symbol": pair[1].0, "terminal": "1"}}));
    }
    let pin0 = crate::Terminal::parse(&json!({"symbol": symbols[0].0, "terminal": "1"})).unwrap();
    let at0 = s.project().unwrap().terminal_position(pin0).unwrap();
    run(&mut s, crate::net_labels::ADD, json!({"name": "PWR_MAIN", "style": "local", "x_nm": at0.x_nm, "y_nm": at0.y_nm}));
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers": copper_layers, "resolve_existing_footprints": true}));
    run(&mut s, INITIALIZE_BASELINE, json!({}));

    let info = s.execute(INSPECT, &json!({"include_uncovered_pads": true})).unwrap();
    let mut by_net = std::collections::BTreeMap::<Uuid, Vec<Value>>::new();
    for pad in info["uncovered_pads"].as_array().unwrap() {
        let net: Uuid = serde_json::from_value(pad["actual_net"].clone()).unwrap();
        by_net.entry(net).or_default().push(json!({"footprint": pad["footprint"], "pad": pad["pad"]}));
    }
    let (net, pad_jsons) = by_net.into_iter().find(|(_, pads)| pads.len() == 4).expect("4-pad persistent net");
    let v = view(&s);
    let mut pads = Vec::new();
    for pj in pad_jsons {
        let pr: PadRef = serde_json::from_value(pj.clone()).unwrap();
        let fp = v.footprint(pj["footprint"].as_str().unwrap()).unwrap();
        let center = fp.pads.iter().find(|p| p.number == pj["pad"].as_str().unwrap()).unwrap().center;
        pads.push((pr, pj, center));
    }
    pads.sort_by_key(|(pr, _, _)| *pr);
    (s, net, pads)
}

fn copper_layer_ids(s: &Session) -> Vec<Uuid> {
    view(s).setup().unwrap().copper_stack().map(|c| c.layer).collect()
}

fn configure_copper_strata(s: &mut Session, mut edit: impl FnMut(usize, &mut Value)) {
    let board = view(s).target.board;
    let mut setup = serde_json::to_value(s.project().unwrap().board.setup.as_ref().unwrap()).unwrap();
    let mut copper_idx = 0usize;
    for stratum in setup["stackup"]["strata"].as_array_mut().unwrap() {
        if stratum["kind"] == "copper" {
            edit(copper_idx, stratum);
            copper_idx += 1;
        }
    }
    if setup["stackup"].get("layer_groups").is_none() {
        setup["stackup"]["layer_groups"] = json!([]);
    }
    s.apply(SET_BOARD_SETUP, &json!({"board": board, "setup": setup, "expected_revision": s.revision()})).unwrap();
}

#[test]
fn no_branch_fast_path_preserves_route_rules() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let layer = copper_layer_ids(&s)[0];
    let board = view(&s).target.board;

    // Assign a net class so applied baseline is non-null.
    run(&mut s, crate::net_classes::CREATE, json!({"name": "Power", "rules": {"preferred_track_width_nm": 500_000}}));
    let class_id = s.project().unwrap().net_classes().definitions[0].id;
    let target = json!({"kind": "persistent", "project": s.project().unwrap().id(), "scope": s.project().unwrap().net_scope(), "net": net});
    run(&mut s, crate::nets::SET_CLASSES, json!({"target": target, "classes": [class_id]}));

    let pad_res = branches_for_pad(view(&s), pads[0].0, Some(layer)).unwrap();
    assert!(pad_res.fast_path);
    assert_eq!(pad_res.selected_source, SelectedSource::NetDefault);
    assert!(pad_res.candidates.is_empty());

    let pair_res = branches_for_pad_pair(view(&s), pads[0].0, pads[1].0, Some(layer)).unwrap();
    assert!(pair_res.fast_path);
    assert_eq!(pair_res.selected_source, SelectedSource::NetDefault);

    let at_reply = s.execute(ROUTE_RULES, &json!({"board": board, "at": pads[0].2, "layer": layer})).unwrap();
    assert_eq!(at_reply["route_rules"]["fast_path"], true);
    assert_eq!(at_reply["route_rules"]["selected_source"]["kind"], "net_default");
    assert_eq!(at_reply["route_rules"]["applied"]["resolution"]["values"]["preferred_track_width_nm"], 500_000);

    let pad_reply = s.execute(ROUTE_RULES, &json!({"board": board, "pad": pads[0].1, "layer": layer})).unwrap();
    assert_eq!(pad_reply["route_rules"]["fast_path"], true);
    assert_eq!(pad_reply["route_rules"]["applied"]["resolution"]["values"]["preferred_track_width_nm"], 500_000);
}

#[test]
fn ipc2221_five_amps_ten_kelvin_35um_outer_vs_inner_and_base_foil_fallback() {
    let (mut s, net, pads) = four_pad_net_fixture(4);
    configure_copper_strata(&mut s, |idx, stratum| {
        stratum.as_object_mut().unwrap().remove("thickness_nm");
        stratum.as_object_mut().unwrap().remove("thickness_basis");
        stratum.as_object_mut().unwrap().remove("thickness_tolerance_nm");
        stratum.as_object_mut().unwrap().remove("base_copper");
        match idx {
            0 => {
                // F.Cu (outer): finished 35 um
                stratum["thickness_nm"] = json!(35_000);
                stratum["thickness_basis"] = json!("nominal");
            }
            1 => {
                // In1.Cu (inner): finished 35 um
                stratum["thickness_nm"] = json!(35_000);
                stratum["thickness_basis"] = json!("minimum");
            }
            2 => {
                // In2.Cu (inner): no finished thickness, stated base foil 35 um
                stratum["base_copper"] = json!({"thickness_nm": 35_000});
            }
            3 => {
                // B.Cu (outer): weight-only base foil (no stated thickness -> must NOT guess)
                stratum["base_copper"] = json!({"weight_milli_oz": 1000});
            }
            _ => {}
        }
    });

    let created = run(
        &mut s,
        CREATE,
        json!({
            "name": "5A Trunk",
            "net": net,
            "pads": [pads[0].1, pads[1].1],
            "current_a": "5",
            "temp_rise_k": "10"
        }),
    );
    let branch_id: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
    let res = resolve_branch(view(&s), branch_id, None).unwrap();
    assert_eq!(res.health, BranchHealth::Active);
    assert_eq!(res.layers.len(), 4);

    let outer_expected = power::ipc2221_min_width_nm_exact("5", 35_000, "10", CopperClass::Outer).unwrap();
    let inner_expected = power::ipc2221_min_width_nm_exact("5", 35_000, "10", CopperClass::Inner).unwrap();
    // Exact IPC-2221A inversion: outer 2,765,522 nm, inner 7,194,338 nm; never rounds below 5 A.
    assert_eq!(outer_expected, 2_765_522);
    assert_eq!(inner_expected, 7_194_338);
    assert!(power::ipc2221_capacity_a(outer_expected, 35_000, 10.0, CopperClass::Outer) >= 5.0);
    assert!(power::ipc2221_capacity_a(outer_expected - 1, 35_000, 10.0, CopperClass::Outer) < 5.0);
    assert!(power::ipc2221_capacity_a(inner_expected, 35_000, 10.0, CopperClass::Inner) >= 5.0);
    assert!(power::ipc2221_capacity_a(inner_expected - 1, 35_000, 10.0, CopperClass::Inner) < 5.0);

    // Layer 0: Outer finished 35 um
    assert_eq!(res.layers[0].copper_class, "outer");
    assert_eq!(res.layers[0].min_width_nm, outer_expected);
    assert_eq!(res.layers[0].preferred_width_nm, Some(outer_expected));
    let d0 = res.layers[0].derivation.as_ref().unwrap();
    assert!(!d0.incomplete_intent);
    assert_eq!(d0.derived_min_width_nm, Some(outer_expected));
    assert_eq!(d0.ipc2221_k, 0.048);

    // Layer 1: Inner finished 35 um
    assert_eq!(res.layers[1].copper_class, "inner");
    assert_eq!(res.layers[1].min_width_nm, inner_expected);
    assert_eq!(res.layers[1].preferred_width_nm, Some(inner_expected));
    let d1 = res.layers[1].derivation.as_ref().unwrap();
    assert!(!d1.incomplete_intent);
    assert_eq!(d1.ipc2221_k, 0.024);

    // Layer 2: Inner base foil fallback 35 um
    assert_eq!(res.layers[2].copper_class, "inner");
    assert_eq!(res.layers[2].min_width_nm, inner_expected);
    let d2 = res.layers[2].derivation.as_ref().unwrap();
    assert!(!d2.incomplete_intent);
    assert_eq!(d2.copper_thickness_nm, Some(35_000));
    assert_eq!(d2.copper_thickness_source, Some(super::resolve::CopperThicknessSource::BaseFoil));

    // Layer 3: Weight-only base foil -> incomplete_intent (never derive thickness from oz weight)
    let d3 = res.layers[3].derivation.as_ref().unwrap();
    assert!(d3.incomplete_intent);
    assert_eq!(d3.derived_min_width_nm, None);
    assert!(d3.missing_inputs.contains(&"copper_thickness_nm"));
    assert!(res.warnings.iter().any(|w| w.code == "incomplete_intent" && w.layer == Some(res.layers[3].layer)));
}

#[test]
fn incomplete_inputs_never_assume_10k_or_unknown_copper() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    configure_copper_strata(&mut s, |_, stratum| {
        stratum["thickness_nm"] = json!(35_000);
        stratum["thickness_basis"] = json!("nominal");
    });

    // Current without temp_rise_k -> must NOT assume 10 K.
    let created = run(
        &mut s,
        CREATE,
        json!({
            "name": "NoRise",
            "net": net,
            "pads": [pads[0].1, pads[1].1],
            "current_a": "5"
        }),
    );
    let branch_id: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
    let res = resolve_branch(view(&s), branch_id, None).unwrap();
    for layer in &res.layers {
        let d = layer.derivation.as_ref().unwrap();
        assert!(d.incomplete_intent);
        assert_eq!(d.temp_rise_k, None);
        assert_eq!(d.derived_min_width_nm, None);
        assert!(d.missing_inputs.contains(&"temp_rise_k"));
    }
    let vd = res.via.count_derivation.as_ref().unwrap();
    assert!(vd.incomplete_intent);
    assert_eq!(vd.derived_min_via_count, None);
    assert!(vd.missing_inputs.contains(&"temp_rise_k"));
    assert!(res.warnings.iter().any(|w| w.code == "incomplete_intent"));

    // Clear copper thickness and supply temp_rise_k -> must report missing copper thickness.
    configure_copper_strata(&mut s, |_, stratum| {
        stratum.as_object_mut().unwrap().remove("thickness_nm");
        stratum.as_object_mut().unwrap().remove("thickness_basis");
        stratum.as_object_mut().unwrap().remove("thickness_tolerance_nm");
        stratum.as_object_mut().unwrap().remove("base_copper");
    });
    let with_rise = run(
        &mut s,
        CREATE,
        json!({
            "name": "UnknownCopper",
            "net": net,
            "pads": [pads[2].1, pads[3].1],
            "current_a": "5",
            "temp_rise_k": "10"
        }),
    );
    let id2: Uuid = serde_json::from_value(with_rise["id"].clone()).unwrap();
    let res2 = resolve_branch(view(&s), id2, None).unwrap();
    for layer in &res2.layers {
        let d = layer.derivation.as_ref().unwrap();
        assert!(d.incomplete_intent);
        assert_eq!(d.derived_min_width_nm, None);
        assert!(d.missing_inputs.contains(&"copper_thickness_nm"));
    }
}

#[test]
fn conservative_via_counts_use_20um_pessimistic_wall_and_explicit_max() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    configure_copper_strata(&mut s, |_, stratum| {
        stratum["thickness_nm"] = json!(35_000);
        stratum["thickness_basis"] = json!("nominal");
    });

    // Effective drill 0.3 mm (300,000 nm), 5 A at 10 K:
    // pessimistic 20 um barrel capacity ~1.601 A -> ceil(5 / 1.601) = 4 vias
    // (optimistic 35 um would be ~2.482 A -> 3 vias).
    let crate::board::power::voltage_drop::BarrelCapacity::Range { pessimistic_a, optimistic_a } = via_barrel_capacity_bounds_a(300_000, 10.0) else {
        panic!("expected barrel capacity range");
    };
    let expected_pessimistic = (5.0 / pessimistic_a).ceil() as u32;
    let optimistic_count = (5.0 / optimistic_a).ceil() as u32;
    assert_eq!(expected_pessimistic, 4);
    assert_eq!(optimistic_count, 3);

    // Explicit min_via_count (2) < derived (4) -> derived wins (4).
    let b1 = run(
        &mut s,
        CREATE,
        json!({
            "name": "DerivedWins",
            "net": net,
            "pads": [pads[0].1, pads[1].1],
            "current_a": "5",
            "temp_rise_k": "10",
            "preferred_via_diameter_nm": 600_000,
            "preferred_via_drill_nm": 300_000,
            "min_via_count": 2
        }),
    );
    let id1: Uuid = serde_json::from_value(b1["id"].clone()).unwrap();
    let r1 = resolve_branch(view(&s), id1, None).unwrap();
    assert_eq!(r1.via.min_via_count, 4);
    let cd1 = r1.via.count_derivation.as_ref().unwrap();
    assert_eq!(cd1.barrel_wall_nm, 20_000);
    assert_eq!(cd1.derived_min_via_count, Some(4));
    assert_eq!(cd1.explicit_min_via_count, Some(2));

    // Explicit min_via_count (6) > derived (4) -> explicit wins (6).
    let b2 = run(
        &mut s,
        CREATE,
        json!({
            "name": "ExplicitWins",
            "net": net,
            "pads": [pads[2].1, pads[3].1],
            "current_a": "5",
            "temp_rise_k": "10",
            "preferred_via_diameter_nm": 600_000,
            "preferred_via_drill_nm": 300_000,
            "min_via_count": 6
        }),
    );
    let id2: Uuid = serde_json::from_value(b2["id"].clone()).unwrap();
    let r2 = resolve_branch(view(&s), id2, None).unwrap();
    assert_eq!(r2.via.min_via_count, 6);
    assert_eq!(r2.via.count_derivation.as_ref().unwrap().derived_min_via_count, Some(4));
}

#[test]
fn override_vs_immutable_floors_conflicts_and_net_scoped_clearance() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];

    // Net class with clearance 450 um, min width 300 um, preferred width 400 um.
    run(
        &mut s,
        crate::net_classes::CREATE,
        json!({"name": "SupplyClass", "rules": {"clearance_nm": 450_000, "min_track_width_nm": 300_000, "preferred_track_width_nm": 400_000}}),
    );
    let class_id = s.project().unwrap().net_classes().definitions[0].id;
    let target = json!({"kind": "persistent", "project": s.project().unwrap().id(), "scope": s.project().unwrap().net_scope(), "net": net});
    run(&mut s, crate::nets::SET_CLASSES, json!({"target": target, "classes": [class_id]}));

    // Add a net-level design rule for clearance (600 um) and preferred width (500 um).
    run(
        &mut s,
        design_rules::CREATE,
        json!({"definition":{"name":"NetClear","kind":"clearance_nm","value_nm":600_000,"scope":{"nets":[net]},"priority":1,"enabled":{"live":true,"full":true}}}),
    );
    run(
        &mut s,
        design_rules::CREATE,
        json!({"definition":{"name":"NetPref","kind":"preferred_track_width_nm","value_nm":500_000,"scope":{"nets":[net]},"priority":1,"enabled":{"live":true,"full":true}}}),
    );

    // Branch with legal preferred width 800 um and max width 1_000 um overrides Net preferred (500 um).
    let created = run(
        &mut s,
        CREATE,
        json!({
            "name": "WideBranch",
            "net": net,
            "pads": [pads[0].1, pads[1].1],
            "min_width_nm": 400_000,
            "preferred_width_nm": 800_000,
            "max_width_nm": 1_000_000,
            "preferred_via_diameter_nm": 700_000,
            "preferred_via_drill_nm": 300_000
        }),
    );
    let branch_id: Uuid = serde_json::from_value(created["id"].clone()).unwrap();

    // Check rules.inspect provenance for preferred width -> Level::Branch overrides Level::Net.
    let pref_inspect = s
        .execute(
            design_rules::INSPECT,
            &json!({"resolve":{"board":board,"net":net,"branch":branch_id,"layer":layer,"kind":"preferred_track_width_nm","mode":"live"}}),
        )
        .unwrap();
    assert_eq!(pref_inspect["level"], "branch");
    assert_eq!(pref_inspect["branch_winner"]["value_nm"], 800_000);
    assert_eq!(pref_inspect["branch_winner"]["branch_id"], json!(branch_id));

    // Check rules.inspect for clearance -> strictly net-scoped (Level::Net, never Branch).
    let clr_inspect = s
        .execute(design_rules::INSPECT, &json!({"resolve":{"board":board,"net":net,"branch":branch_id,"kind":"clearance_nm","mode":"live"}}))
        .unwrap();
    assert_eq!(clr_inspect["level"], "net");
    assert_eq!(clr_inspect["winner"]["value_nm"], 600_000);
    assert!(clr_inspect.get("branch_winner").is_none());

    let res = resolve_branch(view(&s), branch_id, Some(layer)).unwrap();
    assert!(res.feasible);
    assert_eq!(res.clearance_nm, 600_000);
    assert_eq!(res.clearance_level, design_rules::Level::Net);
    assert_eq!(res.layers[0].preferred_width_nm, Some(800_000));

    // Now raise board hard floor min_track_width_nm to 1_200_000 (> branch max 1_000_000) and
    // min_annular_ring_nm to 300_000 (so 700 - 300 = 400 < 600 -> incompatible annular ring).
    run(
        &mut s,
        SET_RULES,
        json!({
            "board": board,
            "rules": RuleValues {
                min_track_width_nm: 1_200_000,
                preferred_track_width_nm: 1_200_000,
                min_annular_ring_nm: 300_000,
                preferred_via_diameter_nm: 1_000_000,
                preferred_via_drill_nm: 300_000,
                ..Default::default()
            }
        }),
    );

    let conflicted = resolve_branch(view(&s), branch_id, Some(layer)).unwrap();
    assert!(!conflicted.feasible);
    // Immutable board floor 1_200_000 is never weakened by branch's 400_000 min.
    assert_eq!(conflicted.layers[0].min_width_nm, 1_200_000);
    assert_eq!(conflicted.layers[0].preferred_width_nm, None);
    assert!(conflicted.conflicts.iter().any(|c| c.code == "infeasible_width_interval"));
    assert!(conflicted.conflicts.iter().any(|c| c.code == "incompatible_via_annular_ring"));

    // Branch with min_width_nm only (no preferred_width_nm) chooses max(inherited_pref, effective_min).
    let min_only = run(
        &mut s,
        CREATE,
        json!({
            "name": "MinOnly",
            "net": net,
            "pads": [pads[2].1, pads[3].1],
            "min_width_nm": 1_500_000
        }),
    );
    let min_only_id: Uuid = serde_json::from_value(min_only["id"].clone()).unwrap();
    let r_min_only = resolve_branch(view(&s), min_only_id, Some(layer)).unwrap();
    assert_eq!(r_min_only.layers[0].min_width_nm, 1_500_000);
    assert_eq!(r_min_only.layers[0].preferred_width_nm, Some(1_500_000));
}

#[test]
fn ordering_ties_and_branches_for_pad_pair() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let layer = copper_layer_ids(&s)[0];
    let board = view(&s).target.board;

    // All share pads[0]; also pair with pads[1] or pads[2] to test pad-pair intersection.
    // B_wide: pref 2.0 mm, min 1.0 mm, pads [0, 1]
    let b_wide: Uuid =
        serde_json::from_value(
            run(
                &mut s,
                CREATE,
                json!({"name":"Zeta","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":2_000_000,"min_width_nm":1_000_000}),
            )["id"]
                .clone(),
        )
        .unwrap();
    // B_high_min: pref 1.0 mm, min 0.9 mm, pads [0, 1]
    let b_high_min: Uuid =
        serde_json::from_value(
            run(&mut s, CREATE, json!({"name":"Beta","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":1_000_000,"min_width_nm":900_000}))
                ["id"]
                .clone(),
        )
        .unwrap();
    // B_alpha: pref 1.0 mm, min 0.5 mm, name "Alpha", pads [0, 2]
    let b_alpha: Uuid =
        serde_json::from_value(
            run(&mut s, CREATE, json!({"name":"Alpha","net":net,"pads":[pads[0].1,pads[2].1],"preferred_width_nm":1_000_000,"min_width_nm":500_000}))
                ["id"]
                .clone(),
        )
        .unwrap();
    // Two ties on pref (1.0 mm), min (0.5 mm), and name ("Gamma") -> ascending UUID breaks tie.
    let b_tie1: Uuid =
        serde_json::from_value(
            run(&mut s, CREATE, json!({"name":"Gamma","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":1_000_000,"min_width_nm":500_000}))
                ["id"]
                .clone(),
        )
        .unwrap();
    let b_tie2: Uuid =
        serde_json::from_value(
            run(&mut s, CREATE, json!({"name":"Gamma","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":1_000_000,"min_width_nm":500_000}))
                ["id"]
                .clone(),
        )
        .unwrap();
    let (tie_lo, tie_hi) = if b_tie1 < b_tie2 { (b_tie1, b_tie2) } else { (b_tie2, b_tie1) };

    let res = branches_for_pad(view(&s), pads[0].0, Some(layer)).unwrap();
    let ordered: Vec<Uuid> = res.candidates.iter().map(|c| c.branch_id).collect();
    assert_eq!(ordered, vec![b_wide, b_high_min, b_alpha, tie_lo, tie_hi]);
    assert_eq!(res.selected_source, SelectedSource::Branch { branch_id: b_wide, revision: 1, name: "Zeta".into() });

    // Intersection for (pads[0], pads[1]) excludes b_alpha (which only covers [0, 2]).
    let pair = branches_for_pad_pair(view(&s), pads[0].0, pads[1].0, Some(layer)).unwrap();
    let pair_ids: Vec<Uuid> = pair.candidates.iter().map(|c| c.branch_id).collect();
    assert_eq!(pair_ids, vec![b_wide, b_high_min, tie_lo, tie_hi]);

    // pcb.route_rules with pad matches branches_for_pad.
    let rpc = s.execute(ROUTE_RULES, &json!({"board": board, "pad": pads[0].1, "layer": layer})).unwrap();
    assert_eq!(rpc["route_rules"]["selected_source"]["branch_id"], json!(b_wide));
    assert_eq!(rpc["route_rules"]["candidates"].as_array().unwrap().len(), 5);
}

#[test]
fn stale_needs_review_excluded_and_inspect_dry_run_preview() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];

    // Preview net_branches.apply with dry_run: true -> returns resolution without mutating session.
    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let preview = s
        .execute(
            APPLY,
            &json!({
                "expected_revision": rev,
                "dry_run": true,
                "operations": [{
                    "op": "create",
                    "name": "PreviewTrunk",
                    "net": net,
                    "pads": [pads[0].1, pads[1].1],
                    "preferred_width_nm": 1_200_000,
                    "min_width_nm": 800_000
                }]
            }),
        )
        .unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), rev);
    assert_eq!(preview["operations"][0]["resolution"]["layers"][0]["preferred_width_nm"], 1_200_000);
    assert_eq!(preview["operations"][0]["resolution"]["health"], "active");

    // Create two branches on pads[0]: StaleBranch (wider, includes pads[3]) and HealthyBranch ([0, 1]).
    let stale_id: Uuid = serde_json::from_value(
        run(
            &mut s,
            CREATE,
            json!({"name":"StaleWide","net":net,"pads":[pads[0].1,pads[3].1],"preferred_width_nm":2_500_000,"min_width_nm":1_500_000}),
        )["id"]
            .clone(),
    )
    .unwrap();
    let healthy_id: Uuid = serde_json::from_value(
        run(
            &mut s,
            CREATE,
            json!({"name":"HealthyNarrow","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":800_000,"min_width_nm":500_000}),
        )["id"]
            .clone(),
    )
    .unwrap();

    // Remove the footprint of pads[3] to make StaleBranch needs_review (PadMissing).
    let fp3 = pads[3].1["footprint"].as_str().unwrap().to_owned();
    run(&mut s, crate::DELETE_FOOTPRINTS, json!({"board": board, "footprints": [fp3]}));

    // net_branches.inspect(resolve: true) reports needs_review + resolution.
    let inspected = s.execute(INSPECT, &json!({"net": net, "resolve": true})).unwrap();
    let stale_entry = inspected["net_branches"].as_array().unwrap().iter().find(|b| b["id"] == json!(stale_id)).unwrap();
    assert_eq!(stale_entry["health"], "needs_review");
    assert_eq!(stale_entry["resolution"]["health"], "needs_review");
    assert!(!stale_entry["review_reasons"].as_array().unwrap().is_empty());

    // Automatic selection at pads[0] excludes StaleWide (even though it's wider) with a warning,
    // and selects HealthyNarrow instead.
    let pad_res = branches_for_pad(view(&s), pads[0].0, Some(layer)).unwrap();
    assert_eq!(pad_res.selected_source, SelectedSource::Branch { branch_id: healthy_id, revision: 1, name: "HealthyNarrow".into() });
    assert!(pad_res.warnings.iter().any(|w| w.code == "needs_review" && w.branch_id == Some(stale_id) && !w.reasons.is_empty()));

    // rules.inspect with stale branch excludes it and attaches needs_review warning.
    let ri = s
        .execute(
            design_rules::INSPECT,
            &json!({"resolve":{"board":board,"net":net,"branch":stale_id,"layer":layer,"kind":"preferred_track_width_nm","mode":"live"}}),
        )
        .unwrap();
    assert!(ri.get("branch_winner").is_none());
    assert!(ri["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "needs_review"));
}

#[test]
fn contact_aware_copper_half_routed_completed_tap_and_connectivity_recompute() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];

    // Trunk covers pads [0, 1, 2]: min 1.5 mm, preferred 2.0 mm.
    let trunk_id: Uuid = serde_json::from_value(
        run(
            &mut s,
            CREATE,
            json!({
                "name": "MainTrunk",
                "net": net,
                "pads": [pads[0].1, pads[1].1, pads[2].1],
                "min_width_nm": 1_500_000,
                "preferred_width_nm": 2_000_000
            }),
        )["id"]
            .clone(),
    )
    .unwrap();

    let p0 = pads[0].2;
    let p1 = pads[1].2;
    let p2 = pads[2].2;

    // 1. Half-routed 2.0 mm continuation leaving pad 0 toward pad 1 (stops halfway).
    let mid01 = Point { x_nm: (p0.x_nm + p1.x_nm) / 2, y_nm: p0.y_nm };
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [p0, mid01], "width_nm": 2_000_000}));
    let trunk_track_id = view(&s).tracks().iter().find(|t| t.width_nm == 2_000_000).unwrap().id;

    let half_res = branches_for_copper(view(&s), trunk_track_id, Some(layer)).unwrap();
    assert_eq!(half_res.selected_source, SelectedSource::Branch { branch_id: trunk_id, revision: 1, name: "MainTrunk".into() });
    assert_eq!(half_res.candidates[0].status, CandidateStatus::UnfinishedCompatible);

    // 2. Place a 0.2 mm tap track on the SAME island (touching pad 0 downwards).
    let tap_end = Point { x_nm: p0.x_nm, y_nm: p0.y_nm - 3_000_000 };
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [p0, tap_end], "width_nm": 200_000}));
    let tap_track_id = view(&s).tracks().iter().find(|t| t.width_nm == 200_000).unwrap().id;

    // 0.2 mm tap is below MainTrunk's 1.5 mm minimum -> stays at Net Default, keeps candidate for promotion.
    let tap_res = branches_for_copper(view(&s), tap_track_id, Some(layer)).unwrap();
    assert_eq!(tap_res.selected_source, SelectedSource::NetDefault);
    assert_eq!(tap_res.candidates.len(), 1);
    assert_eq!(tap_res.candidates[0].branch_id, trunk_id);
    assert_eq!(tap_res.candidates[0].status, CandidateStatus::BelowMinimum);

    // Via touching the 2.0 mm half-routed track selects MainTrunk as unfinished compatible.
    run(&mut s, ADD_VIA, json!({"board": board, "at": mid01, "via_diameter_nm": 800_000, "via_drill_nm": 400_000}));
    let via_id = view(&s).vias()[0].id;
    let via_res = branches_for_copper(view(&s), via_id, None).unwrap();
    assert_eq!(via_res.selected_source, SelectedSource::Branch { branch_id: trunk_id, revision: 1, name: "MainTrunk".into() });
    assert_eq!(via_res.candidates[0].status, CandidateStatus::UnfinishedCompatible);

    // 3. Complete the trunk (merge islands by routing mid01 -> p1 -> p2 at 2.0 mm).
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [mid01, p1], "width_nm": 2_000_000}));
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [p1, p2], "width_nm": 2_000_000}));
    let p1_p2_track_id = view(&s).tracks().iter().find(|t| t.end == p2 || t.start == p2).unwrap().id;

    let completed_res = branches_for_copper(view(&s), trunk_track_id, Some(layer)).unwrap();
    assert_eq!(completed_res.selected_source, SelectedSource::Branch { branch_id: trunk_id, revision: 1, name: "MainTrunk".into() });
    assert_eq!(completed_res.candidates[0].status, CandidateStatus::CompletedCompatible);

    // Querying via pcb.route_rules(copper: ...) gives identical result.
    let rpc = s.execute(ROUTE_RULES, &json!({"board": board, "copper": trunk_track_id, "layer": layer})).unwrap();
    assert_eq!(rpc["route_rules"]["selected_source"]["branch_id"], json!(trunk_id));
    assert_eq!(rpc["route_rules"]["candidates"][0]["status"], "completed_compatible");

    // 4. Add an unfinished branch [pads[2], pads[3]] (min 1.0 mm, pref 1.8 mm) -> unfinished beats completed.
    let ext_id: Uuid = serde_json::from_value(
        run(
            &mut s,
            CREATE,
            json!({
                "name": "ExtUnfinished",
                "net": net,
                "pads": [pads[2].1, pads[3].1],
                "min_width_nm": 1_000_000,
                "preferred_width_nm": 1_800_000
            }),
        )["id"]
            .clone(),
    )
    .unwrap();
    let comp_vs_unfin = branches_for_copper(view(&s), trunk_track_id, Some(layer)).unwrap();
    assert_eq!(comp_vs_unfin.selected_source, SelectedSource::Branch { branch_id: ext_id, revision: 1, name: "ExtUnfinished".into() });
    assert_eq!(comp_vs_unfin.candidates[0].status, CandidateStatus::UnfinishedCompatible);
    assert_eq!(comp_vs_unfin.candidates[1].branch_id, trunk_id);
    assert_eq!(comp_vs_unfin.candidates[1].status, CandidateStatus::CompletedCompatible);

    // 5. Recompute after split: delete p1 -> p2 track so pad 2 disconnects from trunk_track_id.
    run(&mut s, DELETE_TRACKS, json!({"board": board, "tracks": [p1_p2_track_id]}));
    let after_split = branches_for_copper(view(&s), trunk_track_id, Some(layer)).unwrap();
    // MainTrunk is unfinished again (pads[2] is off component) and ExtUnfinished has no member on component.
    assert_eq!(after_split.selected_source, SelectedSource::Branch { branch_id: trunk_id, revision: 1, name: "MainTrunk".into() });
    assert_eq!(after_split.candidates.len(), 1);
    assert_eq!(after_split.candidates[0].status, CandidateStatus::UnfinishedCompatible);

    // 6. Recompute after shove/move: move tap_track_id away from pad 0 so it floats disconnected.
    run(&mut s, MOVE_TRACKS, json!({"board": board, "tracks": [tap_track_id], "dx_nm": 0, "dy_nm": -10_000_000}));
    let after_shove = branches_for_copper(view(&s), tap_track_id, Some(layer)).unwrap();
    assert_eq!(after_shove.selected_source, SelectedSource::NetDefault);
    assert!(after_shove.candidates.is_empty());

    // 7. Verify NO branch IDs are ever saved on tracks or vias in native board storage.
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let board_doc: Value = serde_json::from_slice(&saved[&test_board_path(&saved)]).unwrap();
    for track in board_doc["tracks"].as_array().unwrap() {
        assert!(track.get("branch").is_none() && track.get("branch_id").is_none() && track.get("net_branch").is_none());
    }
    for via in board_doc["vias"].as_array().unwrap() {
        assert!(via.get("branch").is_none() && via.get("branch_id").is_none() && via.get("net_branch").is_none());
    }
}

/// Multi-purpose fixture: 4 resistors with pin 1 wired into persistent `PWR_MAIN` (`net_a`),
/// pin 2 of resistors 2 & 3 wired into a second net (persistent `NET_B` when `label_second` is
/// true, or an assigned unpromoted derived net lacking a persistent mapping when false), plus
/// `extra_unrelated` distant footprints placed before baseline initialization.
type TwoNetFixture = (Session, Uuid, Vec<(PadRef, Value, Point)>, Option<Uuid>, Vec<(PadRef, Value, Point)>);

fn two_net_fixture(copper_layers: u64, label_second: bool, extra_unrelated: usize) -> TwoNetFixture {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    let total = 4 + extra_unrelated;
    for i in 0..total {
        let (x, y) = if i < 4 {
            (i as i64 * 10_000_000, 0)
        } else {
            let k = (i - 4) as i64;
            (50_000_000 + (k % 10) * 15_000_000, 50_000_000 + (k / 10) * 15_000_000)
        };
        run(&mut s, PLACE_RESISTOR, json!({"x_nm": x, "y_nm": y}));
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|sym| (sym.id(), sym.component)).collect();
    let def = crate::board::definition::basic_components("resistor-0402").unwrap();
    for (i, (_, component)) in symbols.iter().enumerate() {
        let part = format!("component-{component}");
        run(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({
                "component": part,
                "library": def.library,
                "definition": def.id,
                "definition_revision": def.revision,
                "mapping": {"1": "1", "2": "2"}
            }),
        );
        let (x, y) = if i < 4 {
            (i as i64 * 10_000_000, 5_000_000)
        } else {
            let k = (i - 4) as i64;
            (500_000_000 + (k % 10) * 5_000_000, 500_000_000 + (k / 10) * 5_000_000)
        };
        run(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component": part, "x_nm": x, "y_nm": y}));
    }
    for pair in symbols[..4].windows(2) {
        run(&mut s, CONNECT_PINS, json!({"from": {"symbol": pair[0].0, "terminal": "1"}, "to": {"symbol": pair[1].0, "terminal": "1"}}));
    }
    let pin0 = crate::Terminal::parse(&json!({"symbol": symbols[0].0, "terminal": "1"})).unwrap();
    let at0 = s.project().unwrap().terminal_position(pin0).unwrap();
    run(&mut s, crate::net_labels::ADD, json!({"name": "PWR_MAIN", "style": "local", "x_nm": at0.x_nm, "y_nm": at0.y_nm}));

    run(&mut s, CONNECT_PINS, json!({"from": {"symbol": symbols[2].0, "terminal": "2"}, "to": {"symbol": symbols[3].0, "terminal": "2"}}));
    if label_second {
        let pin_b = crate::Terminal::parse(&json!({"symbol": symbols[2].0, "terminal": "2"})).unwrap();
        let at_b = s.project().unwrap().terminal_position(pin_b).unwrap();
        run(&mut s, crate::net_labels::ADD, json!({"name": "NET_B", "style": "local", "x_nm": at_b.x_nm, "y_nm": at_b.y_nm}));
    }

    // Grow the accepted terminal table and registry, not just the geometry index.
    for (i, (symbol, _)) in symbols.iter().skip(4).take(10).enumerate() {
        let pin = crate::Terminal::parse(&json!({"symbol": symbol, "terminal": "1"})).unwrap();
        let at = s.project().unwrap().terminal_position(pin).unwrap();
        run(&mut s, crate::net_labels::ADD, json!({"name":format!("DISTANT_{i}"), "style":"local", "x_nm":at.x_nm, "y_nm":at.y_nm}));
    }
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers": copper_layers, "resolve_existing_footprints": true}));
    run(&mut s, INITIALIZE_BASELINE, json!({}));

    let info = s.execute(INSPECT, &json!({"include_uncovered_pads": true})).unwrap();
    let mut by_net = std::collections::BTreeMap::<Uuid, Vec<Value>>::new();
    for pad in info["uncovered_pads"].as_array().unwrap() {
        let net: Uuid = serde_json::from_value(pad["actual_net"].clone()).unwrap();
        by_net.entry(net).or_default().push(json!({"footprint": pad["footprint"], "pad": pad["pad"]}));
    }
    let to_pads = |jsons: Vec<Value>| {
        let v = view(&s);
        let mut out = Vec::new();
        for pj in jsons {
            let pr: PadRef = serde_json::from_value(pj.clone()).unwrap();
            let fp = v.footprint(pj["footprint"].as_str().unwrap()).unwrap();
            let center = fp.pads.iter().find(|p| p.number == pj["pad"].as_str().unwrap()).unwrap().center;
            out.push((pr, pj, center));
        }
        out.sort_by_key(|(pr, _, _)| *pr);
        out
    };
    let (net_a, pads_a_json) = by_net.iter().find(|(_, p)| p.len() == 4).map(|(&n, p)| (n, p.clone())).expect("4-pad persistent net");
    let pads_a = to_pads(pads_a_json);
    let (net_b, pads_b) = if let Some((&nb, pb)) = by_net.iter().find(|(n, p)| **n != net_a && p.len() == 2) {
        (Some(nb), to_pads(pb.clone()))
    } else {
        // Derived unmapped net on pin 2 of footprints 2 and 3.
        let v = view(&s);
        let derived = [pads_a[2].1["footprint"].as_str().unwrap(), pads_a[3].1["footprint"].as_str().unwrap()]
            .into_iter()
            .map(|fp_id| {
                let pj = json!({"footprint": fp_id, "pad": "2"});
                let pr: PadRef = serde_json::from_value(pj.clone()).unwrap();
                let fp = v.footprint(fp_id).unwrap();
                let pad2 = fp.pads.iter().find(|p| p.number == "2").unwrap();
                assert!(pad2.net_membership.is_some(), "derived pad must have an assigned board membership");
                (pr, pj, pad2.center)
            })
            .collect();
        (None, derived)
    };
    (s, net_a, pads_a, net_b, pads_b)
}

#[test]
fn f1_locality_reuses_snapshot_index_and_bounds_copper_query_work() {
    use super::resolve::{COPPER_QUERY_BRANCHES_CHECKED, COPPER_QUERY_CANDIDATE_SHAPES, SNAPSHOT_INDEX_BUILDS};
    use crate::board::{update::TERMINAL_NET_INDEX_BUILDS, view::FOOTPRINT_GEOMETRY_RESOLUTIONS};
    use crate::nets::{LINEAGE_RECORD_VISITS, LINEAR_REGISTRY_VISITS};

    let reset = || {
        TERMINAL_NET_INDEX_BUILDS.set(0);
        LINEAGE_RECORD_VISITS.set(0);
        LINEAR_REGISTRY_VISITS.set(0);
        SNAPSHOT_INDEX_BUILDS.with(|c| c.set(0));
        COPPER_QUERY_CANDIDATE_SHAPES.with(|c| c.set(0));
        COPPER_QUERY_BRANCHES_CHECKED.with(|c| c.set(0));
        FOOTPRINT_GEOMETRY_RESOLUTIONS.with(|c| c.set(0));
    };
    let read_counts = || {
        assert_eq!(TERMINAL_NET_INDEX_BUILDS.get(), 0);
        assert_eq!(LINEAGE_RECORD_VISITS.get(), 0);
        assert_eq!(LINEAR_REGISTRY_VISITS.get(), 0);
        (
            SNAPSHOT_INDEX_BUILDS.with(|c| c.get()),
            COPPER_QUERY_CANDIDATE_SHAPES.with(|c| c.get()),
            COPPER_QUERY_BRANCHES_CHECKED.with(|c| c.get()),
            FOOTPRINT_GEOMETRY_RESOLUTIONS.with(|c| c.get()),
        )
    };

    // Baseline small board: 4 footprints, 1 branch on PWR_MAIN, 1 track leaving pads[0].
    let (mut small, net_small, pads_small, _, _) = two_net_fixture(2, true, 0);
    let board_small = view(&small).target.board;
    let layer_small = copper_layer_ids(&small)[0];
    let trunk_small: Uuid = serde_json::from_value(
        run(
            &mut small,
            CREATE,
            json!({
                "name": "LocalTrunk",
                "net": net_small,
                "pads": [pads_small[0].1, pads_small[1].1],
                "min_width_nm": 1_000_000,
                "preferred_width_nm": 1_500_000
            }),
        )["id"]
            .clone(),
    )
    .unwrap();
    let mid_small = Point { x_nm: (pads_small[0].2.x_nm + pads_small[1].2.x_nm) / 2, y_nm: pads_small[0].2.y_nm };
    run(&mut small, ADD_TRACKS, json!({"board": board_small, "layer": layer_small, "points": [pads_small[0].2, mid_small], "width_nm": 1_500_000}));
    let track_small = view(&small).tracks()[0].id;

    reset();
    let first = branches_for_copper(view(&small), track_small, Some(layer_small)).unwrap();
    assert_eq!(first.selected_source, SelectedSource::Branch { branch_id: trunk_small, revision: 1, name: "LocalTrunk".into() });
    assert_eq!(SNAPSHOT_INDEX_BUILDS.with(|c| c.get()), 1);

    reset();
    let warm = branches_for_copper(view(&small), track_small, Some(layer_small)).unwrap();
    assert_eq!(warm.selected_source, first.selected_source);
    let (base_builds, base_shapes, base_branches, base_fps) = read_counts();
    assert_eq!(base_builds, 0, "repeat query on same snapshot must reuse BranchSnapshotIndex");
    assert_eq!(base_branches, 1);

    // Large board: identical contacted island + 100 distant footprints, 100 distant tracks, and
    // 10 unrelated branches on NET_B.
    let (mut big, net_big, pads_big, net_b, pads_b) = two_net_fixture(2, true, 100);
    assert!(big.project().unwrap().net_registry.records.len() > small.project().unwrap().net_registry.records.len());
    let board_big = view(&big).target.board;
    let layer_big = copper_layer_ids(&big)[0];
    let project = big.project().unwrap().id();
    let scope = big.project().unwrap().net_scope();
    run(&mut big, net_classes::CREATE, json!({"name":"LocalClass","rules":{}}));
    let class = big.project().unwrap().net_classes().definitions[0].id;
    run(&mut big, crate::nets::SET_CLASSES, json!({"target":{"kind":"persistent","project":project,"scope":scope,"net":net_big},"classes":[class]}));
    run(
        &mut big,
        crate::nets::intent::SET,
        json!({"version":1,"target":{"kind":"net","address":{"project":project,"scope":scope,"net":net_big}},"intent":{"allowed_temperature_rise":{"value":"10","unit":"K"}}}),
    );
    let trunk_big: Uuid = serde_json::from_value(
        run(
            &mut big,
            CREATE,
            json!({
                "name": "LocalTrunk",
                "net": net_big,
                "current_a": "1",
                "pads": [pads_big[0].1, pads_big[1].1],
                "min_width_nm": 1_000_000,
                "preferred_width_nm": 1_500_000
            }),
        )["id"]
            .clone(),
    )
    .unwrap();
    let mid_big = Point { x_nm: (pads_big[0].2.x_nm + pads_big[1].2.x_nm) / 2, y_nm: pads_big[0].2.y_nm };
    run(&mut big, ADD_TRACKS, json!({"board": board_big, "layer": layer_big, "points": [pads_big[0].2, mid_big], "width_nm": 1_500_000}));
    let track_big = view(&big).tracks()[0].id;

    for i in 0..100i64 {
        let x = 500_000_000 + (i % 10) * 5_000_000;
        let y = 600_000_000 + (i / 10) * 5_000_000;
        run(
            &mut big,
            ADD_TRACKS,
            json!({
                "board": board_big,
                "layer": layer_big,
                "points": [Point { x_nm: x, y_nm: y }, Point { x_nm: x + 2_000_000, y_nm: y }],
                "width_nm": 250_000
            }),
        );
    }
    let net_b = net_b.expect("unrelated persistent net");
    for i in 0..10 {
        run(
            &mut big,
            CREATE,
            json!({
                "name": format!("Unrelated-{i}"),
                "net": net_b,
                "pads": [pads_b[0].1, pads_b[1].1],
                "min_width_nm": 300_000
            }),
        );
    }

    reset();
    let after_first = branches_for_copper(view(&big), track_big, Some(layer_big)).unwrap();
    assert_eq!(after_first.selected_source, SelectedSource::Branch { branch_id: trunk_big, revision: 1, name: "LocalTrunk".into() });
    assert_eq!(SNAPSHOT_INDEX_BUILDS.with(|c| c.get()), 1);

    reset();
    let after_warm = branches_for_copper(view(&big), track_big, Some(layer_big)).unwrap();
    assert_eq!(after_warm.selected_source, after_first.selected_source);
    let (big_builds, big_shapes, big_branches, big_fps) = read_counts();
    assert_eq!(big_builds, 0);
    assert_eq!(big_branches, base_branches, "unrelated-net branches must not be checked");
    assert_eq!(big_fps, base_fps, "unrelated footprints must not be resolved");
    assert_eq!(big_shapes, base_shapes, "unrelated copper shapes must not be touched");

    let query = json!({"board":board_big, "copper":track_big, "layer":layer_big});
    let cold = big.execute(ROUTE_RULES, &query).unwrap();
    assert!(cold["route_rules"]["applied"].is_object());
    reset();
    assert_eq!(big.execute(ROUTE_RULES, &query).unwrap(), cold);
    assert_eq!(read_counts().0, 0);

    // Mutating the board invalidates the snapshot index (rebuilds once, then reuses again).
    run(
        &mut big,
        ADD_TRACKS,
        json!({"board": board_big, "layer": layer_big, "points": [Point { x_nm: 700_000_000, y_nm: 700_000_000 }, Point { x_nm: 702_000_000, y_nm: 700_000_000 }], "width_nm": 250_000}),
    );
    reset();
    branches_for_copper(view(&big), track_big, Some(layer_big)).unwrap();
    assert_eq!(SNAPSHOT_INDEX_BUILDS.with(|c| c.get()), 1);
    reset();
    branches_for_copper(view(&big), track_big, Some(layer_big)).unwrap();
    assert_eq!(SNAPSHOT_INDEX_BUILDS.with(|c| c.get()), 0);
}

#[test]
fn f2_intrinsic_local_copper_and_unmapped_pad_conflict_detection() {
    use crate::board::{
        local_nets::{LocalNets, Row as LocalRow},
        track::Track,
    };

    let (mut s, net, pads, net_b, pads_b) = two_net_fixture(2, true, 0);
    let net_b = net_b.expect("second net");
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];

    run(
        &mut s,
        CREATE,
        json!({
            "name": "PowerBranch",
            "net": net,
            "pads": [pads[0].1, pads[2].1],
            "min_width_nm": 500_000,
            "preferred_width_nm": 800_000
        }),
    );

    let p0 = pads[0].2;
    let stub_end = Point { x_nm: p0.x_nm, y_nm: p0.y_nm - 2_000_000 };
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [p0, stub_end], "width_nm": 800_000}));
    let stub_id = view(&s).tracks()[0].id;

    // 1. Imported local net LOCAL_A assigned to a track touching branch pad on PWR_MAIN.
    let mut proj = (*s.snapshot().unwrap()).clone();
    let local_table =
        LocalNets::from_rows(vec![LocalRow::Net { id: 1, name: "LOCAL_A".into() }, LocalRow::Copper { object: stub_id, net: 1 }], &proj.board)
            .unwrap();
    Arc::make_mut(&mut proj.board).local_nets = Arc::new(local_table);
    let mut local_session = Session::default();
    local_session.open_snapshot(Arc::new(proj));

    let conflict = branches_for_copper(view(&local_session), stub_id, Some(layer)).unwrap();
    assert_eq!(conflict.selected_source, SelectedSource::NetDefault);
    assert_eq!(conflict.net, None);
    assert!(conflict.candidates.is_empty());
    assert!(conflict.warnings.iter().any(|w| w.code == "conflicting_nets"), "{:?}", conflict.warnings);

    // 2. Track touching ONLY an assigned pad whose board membership has no persistent mapping
    //    (e.g. unpromoted/retired registry entry) fails closed with `unresolved_net`.
    let pad2_center = pads_b[0].2;
    let pad2_stub = Point { x_nm: pad2_center.x_nm, y_nm: pad2_center.y_nm + 2_000_000 };
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [pad2_center, pad2_stub], "width_nm": 200_000}));
    let pad2_track = view(&s).tracks().iter().find(|t| t.start == pad2_center || t.end == pad2_center).unwrap().id;

    let mut unmapped_proj = (*s.snapshot().unwrap()).clone();
    Arc::make_mut(&mut Arc::make_mut(&mut unmapped_proj.net_registry).records).retain(|r| r.id != net_b);
    let mut unmapped_session = Session::default();
    unmapped_session.open_snapshot(Arc::new(unmapped_proj.clone()));

    let unresolved = branches_for_copper(view(&unmapped_session), pad2_track, Some(layer)).unwrap();
    assert_eq!(unresolved.selected_source, SelectedSource::NetDefault);
    assert_eq!(unresolved.net, None);
    assert!(unresolved.warnings.iter().any(|w| w.code == "unresolved_net"), "{:?}", unresolved.warnings);

    // 3. Shorting that assigned unmapped pad onto branch pad 2 (PWR_MAIN) compares distinct
    //    memberships BEFORE persistent mapping and refuses to select PowerBranch.
    let short_id = Uuid::from_u128(0x5407_0001);
    let board_mut = Arc::make_mut(&mut unmapped_proj.board);
    board_mut.tracks.push(Track { id: short_id, locked: false, layer, start: pads[2].2, end: pad2_center, width_nm: 200_000 });
    board_mut.tracks.sort_by_key(|t| t.id);
    let mut shorted_session = Session::default();
    shorted_session.open_snapshot(Arc::new(unmapped_proj));

    let short_conflict = branches_for_copper(view(&shorted_session), pad2_track, Some(layer)).unwrap();
    assert_eq!(short_conflict.selected_source, SelectedSource::NetDefault);
    assert_eq!(short_conflict.net, None);
    assert!(short_conflict.candidates.is_empty());
    assert!(short_conflict.warnings.iter().any(|w| w.code == "conflicting_nets"), "{:?}", short_conflict.warnings);
}

#[test]
fn f3_no_branch_fast_path_preserves_class_policy_for_copper_and_at() {
    let (mut s, net, pads, other_net, other_pads) = two_net_fixture(2, true, 0);
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];

    run(
        &mut s,
        crate::net_classes::CREATE,
        json!({"name": "HardClass", "rules": {"min_track_width_nm": 400_000, "preferred_track_width_nm": 650_000}}),
    );
    let class_id = s.project().unwrap().net_classes().definitions[0].id;
    let target = json!({"kind": "persistent", "project": s.project().unwrap().id(), "scope": s.project().unwrap().net_scope(), "net": net});
    run(&mut s, crate::nets::SET_CLASSES, json!({"target": target, "classes": [class_id]}));

    let p0 = pads[0].2;
    let mid = Point { x_nm: p0.x_nm + 3_000_000, y_nm: p0.y_nm };
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [p0, mid], "width_nm": 650_000}));
    run(&mut s, ADD_VIA, json!({"board": board, "at": mid, "via_diameter_nm": 800_000, "via_drill_nm": 400_000}));
    let track_id = view(&s).tracks()[0].id;
    let via_id = view(&s).vias()[0].id;

    // Empty branch storage: copper (track & via) and point queries preserve hard class limits.
    let before_track = s.execute(ROUTE_RULES, &json!({"board": board, "copper": track_id, "layer": layer})).unwrap();
    let before_via = s.execute(ROUTE_RULES, &json!({"board": board, "copper": via_id, "layer": layer})).unwrap();
    let before_at = s.execute(ROUTE_RULES, &json!({"board": board, "at": mid, "layer": layer})).unwrap();
    for reply in [&before_track, &before_via, &before_at] {
        assert_eq!(reply["route_rules"]["fast_path"], true);
        assert_eq!(reply["route_rules"]["net"], json!(net));
        assert_eq!(reply["route_rules"]["applied"]["resolution"]["values"]["min_track_width_nm"], 400_000);
        assert_eq!(reply["route_rules"]["applied"]["resolution"]["values"]["preferred_track_width_nm"], 650_000);
    }

    // Adding an unrelated branch on another persistent net must not change the contacted net's
    // applied class policy.
    run(
        &mut s,
        CREATE,
        json!({"name": "OtherBranch", "net": other_net.unwrap(), "pads": [other_pads[0].1, other_pads[1].1], "min_width_nm": 300_000}),
    );

    let after_track = s.execute(ROUTE_RULES, &json!({"board": board, "copper": track_id, "layer": layer})).unwrap();
    let after_via = s.execute(ROUTE_RULES, &json!({"board": board, "copper": via_id, "layer": layer})).unwrap();
    let after_at = s.execute(ROUTE_RULES, &json!({"board": board, "at": mid, "layer": layer})).unwrap();
    assert_eq!(after_track["route_rules"]["applied"], before_track["route_rules"]["applied"]);
    assert_eq!(after_via["route_rules"]["applied"], before_via["route_rules"]["applied"]);
    assert_eq!(after_at["route_rules"]["applied"], before_at["route_rules"]["applied"]);
}

#[test]
fn f4_rules_inspect_matches_effective_branch_resolution_at_every_level() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];

    // Project floor 600 um > Net floor 300 um; Project clearance 900 um > Net clearance 500 um.
    run(
        &mut s,
        design_rules::CREATE,
        json!({"definition":{"name":"ProjMin","kind":"min_track_width_nm","value_nm":600_000,"scope":{},"priority":1,"enabled":{"live":true,"full":true}}}),
    );
    let proj_min_id = s.project().unwrap().design_rules().iter().find(|r| r.name == "ProjMin").unwrap().id;
    run(
        &mut s,
        design_rules::CREATE,
        json!({"definition":{"name":"NetMin","kind":"min_track_width_nm","value_nm":300_000,"scope":{"nets":[net]},"priority":1,"enabled":{"live":true,"full":true}}}),
    );
    run(
        &mut s,
        design_rules::CREATE,
        json!({"definition":{"name":"ProjClr","kind":"clearance_nm","value_nm":900_000,"scope":{},"priority":1,"enabled":{"live":true,"full":true}}}),
    );
    let proj_clr_id = s.project().unwrap().design_rules().iter().find(|r| r.name == "ProjClr").unwrap().id;
    run(
        &mut s,
        design_rules::CREATE,
        json!({"definition":{"name":"NetClr","kind":"clearance_nm","value_nm":500_000,"scope":{"nets":[net]},"priority":1,"enabled":{"live":true,"full":true}}}),
    );

    // Two equal-rank Net preferences that disagree -> overridden cleanly by legal Branch preference.
    run(
        &mut s,
        design_rules::CREATE,
        json!({"definition":{"name":"NetPrefA","kind":"preferred_track_width_nm","value_nm":650_000,"scope":{"nets":[net]},"priority":1,"enabled":{"live":true,"full":true}}}),
    );
    run(
        &mut s,
        design_rules::CREATE,
        json!({"definition":{"name":"NetPrefB","kind":"preferred_track_width_nm","value_nm":700_000,"scope":{"nets":[net]},"priority":1,"enabled":{"live":true,"full":true}}}),
    );

    let count_only = run(&mut s, CREATE, json!({"name":"CountOnly","net":net,"pads":[pads[0].1,pads[1].1],"min_via_count":2}));
    let tied = s
        .execute(
            design_rules::INSPECT,
            &json!({"resolve":{"board":board,"branch":count_only["id"],"layer":layer,"kind":"preferred_track_width_nm","mode":"live"}}),
        )
        .unwrap();
    assert_eq!(tied["level"], "net");
    assert!(tied["winner"].is_null());
    assert_eq!(tied["conflicts"].as_array().unwrap().len(), 1);
    let contributors = tied["contributors"].as_array().unwrap();
    assert_eq!(contributors.len(), 2);
    for rule in s.project().unwrap().design_rules().iter().filter(|r| r.name.starts_with("NetPref")) {
        assert!(contributors.contains(&json!({"id":rule.id,"revision":rule.revision,"level":"net","source":"design_rule","kind":"preferred_track_width_nm","value_nm":rule.value_nm})));
    }

    let branch_id: Uuid = serde_json::from_value(
        run(
            &mut s,
            CREATE,
            json!({
                "name": "Pref800",
                "net": net,
                "pads": [pads[0].1, pads[1].1],
                "preferred_width_nm": 800_000
            }),
        )["id"]
            .clone(),
    )
    .unwrap();

    // Effective min width is 600,000 nm from Project floor (NOT 300,000 nm from Net).
    let res = resolve_branch(view(&s), branch_id, Some(layer)).unwrap();
    assert_eq!(res.layers[0].min_width_nm, 600_000);
    let min_inspect = s
        .execute(
            design_rules::INSPECT,
            &json!({"resolve":{"board":board,"net":net,"branch":branch_id,"layer":layer,"kind":"min_track_width_nm","mode":"live"}}),
        )
        .unwrap();
    assert_eq!(min_inspect["level"], "project");
    assert_eq!(min_inspect["winner"]["id"], json!(proj_min_id));
    assert_eq!(min_inspect["winner"]["value_nm"], 600_000);
    assert!(min_inspect.get("branch_winner").is_none());

    // Legal branch preference overrides disagreeing base Net preferences with no stale conflict.
    let pref_inspect = s
        .execute(
            design_rules::INSPECT,
            &json!({"resolve":{"board":board,"net":net,"branch":branch_id,"layer":layer,"kind":"preferred_track_width_nm","mode":"live"}}),
        )
        .unwrap();
    assert_eq!(pref_inspect["level"], "branch");
    assert_eq!(pref_inspect["branch_winner"]["value_nm"], 800_000);
    assert_eq!(pref_inspect["conflicts"], json!([]));

    // Clearance stays net-scoped and enforces the stricter Project floor (900,000 nm).
    let clr_inspect = s
        .execute(design_rules::INSPECT, &json!({"resolve":{"board":board,"net":net,"branch":branch_id,"kind":"clearance_nm","mode":"live"}}))
        .unwrap();
    assert_eq!(clr_inspect["level"], "project");
    assert_eq!(clr_inspect["winner"]["id"], json!(proj_clr_id));
    assert_eq!(clr_inspect["winner"]["value_nm"], 900_000);
    assert!(clr_inspect.get("branch_winner").is_none());

    // Tighter board floor (700 um) beats both Project (600 um) and Net (300 um) and reports
    // authored board Settings.id in contributors.
    run(
        &mut s,
        SET_RULES,
        json!({
            "board": board,
            "rules": RuleValues {
                min_track_width_nm: 700_000,
                preferred_track_width_nm: 700_000,
                ..Default::default()
            }
        }),
    );
    let authored_id = view(&s).authored_rules().unwrap().id;
    let board_inspect = s
        .execute(
            design_rules::INSPECT,
            &json!({"resolve":{"board":board,"net":net,"branch":branch_id,"layer":layer,"kind":"min_track_width_nm","mode":"live"}}),
        )
        .unwrap();
    assert_eq!(board_inspect["level"], "board");
    assert!(board_inspect["winner"].is_null());
    assert_eq!(board_inspect["contributors"][0]["source"], "board_rule");
    assert_eq!(board_inspect["contributors"][0]["id"], json!(authored_id));
    assert_eq!(board_inspect["contributors"][0]["value_nm"], 700_000);
}

fn net_rule(net: Uuid, kind: &str, value_nm: i64, priority: u32) -> Value {
    json!({"name":kind,"kind":kind,"value_nm":value_nm,"scope":{"nets":[net]},"priority":priority,"enabled":{"live":true,"full":true}})
}

#[test]
fn equal_hard_bounds_rank_priority_then_uuid_and_keep_peers() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];
    let branch = run(&mut s, CREATE, json!({"name":"Feed","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":800_000}));
    for (kind, value) in [("min_track_width_nm", 600_000), ("max_via_diameter_nm", 900_000)] {
        for _ in 0..2 {
            run(&mut s, design_rules::CREATE, json!({"definition":net_rule(net,kind,value,1)}));
        }
        let ids: Vec<_> = s.project().unwrap().design_rules().iter().filter(|r| r.kind.as_str() == kind).map(|r| r.id).collect();
        let query = json!({"resolve":{"board":board,"branch":branch["id"],"layer":layer,"kind":kind,"mode":"live"}});
        for (i, priority, expected) in [(0, 1, vec![ids[0], ids[1]]), (0, 2, vec![ids[0]]), (1, 3, vec![ids[1]]), (0, 3, vec![ids[0], ids[1]])] {
            if priority != 1 {
                run(&mut s, design_rules::UPDATE, json!({"rule":ids[i],"definition":net_rule(net,kind,value,priority)}));
            }
            let result = s.execute(design_rules::INSPECT, &query).unwrap();
            assert_eq!(result["winner"]["id"], json!(expected[0]));
            assert_eq!(result["winner"]["priority"], priority);
            let actual: Vec<_> = result["contributors"].as_array().unwrap().iter().map(|c| c["id"].clone()).collect();
            assert_eq!(json!(actual), json!(expected));
        }
    }
}

#[test]
fn rejected_net_preferences_report_both_sides_without_invalidating_limits() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];
    let branch = run(&mut s, CREATE, json!({"name":"Count","net":net,"pads":[pads[0].1,pads[1].1],"min_via_count":2}));
    let width = [("min_track_width_nm", 600_000), ("preferred_track_width_nm", 400_000)];
    let ring = [("min_annular_ring_nm", 120_000), ("preferred_via_diameter_nm", 600_000), ("preferred_via_drill_nm", 450_000)];
    for &(kind, value) in width.iter().chain(&ring) {
        run(&mut s, design_rules::CREATE, json!({"definition":net_rule(net,kind,value,1)}));
    }
    let verify = |s: &mut Session, operands: &[(&str, i64)]| {
        let expected: Vec<_> = operands
            .iter()
            .map(|&(kind, value)| {
                let rule = s.project().unwrap().design_rules().iter().find(|r| r.kind.as_str() == kind).unwrap();
                json!({"id":rule.id,"revision":rule.revision,"kind":kind,"level":"net","source":"design_rule","value_nm":value})
            })
            .collect();
        for &(kind, value) in operands {
            let reply = s
                .execute(design_rules::INSPECT, &json!({"resolve":{"board":board,"branch":branch["id"],"kind":kind,"mode":"live","layer":layer}}))
                .unwrap();
            assert_eq!(reply["level"], "net");
            assert!(reply.get("branch_winner").is_none());
            assert_eq!(reply["conflicts"].as_array().unwrap().len(), 1);
            assert_eq!(reply["contributors"], json!(expected));
            if kind.starts_with("preferred_") {
                assert!(reply["winner"].is_null());
            } else {
                assert_eq!(reply["winner"]["value_nm"], value);
            }
        }
    };
    verify(&mut s, &width);
    verify(&mut s, &ring);
    run(&mut s, design_rules::CREATE, json!({"definition":net_rule(net,"max_via_drill_nm",400_000,1)}));
    verify(&mut s, &[("max_via_drill_nm", 400_000), ring[2]]);
}

#[test]
fn f5_board_provenance_uses_authored_settings_id_not_board_uuid() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];

    run(
        &mut s,
        SET_RULES,
        json!({
            "board": board,
            "rules": RuleValues {
                clearance_nm: 320_000,
                min_track_width_nm: 350_000,
                preferred_track_width_nm: 450_000,
                min_via_diameter_nm: 650_000,
                preferred_via_diameter_nm: 750_000,
                min_via_drill_nm: 300_000,
                preferred_via_drill_nm: 350_000,
                min_annular_ring_nm: 150_000,
                ..Default::default()
            }
        }),
    );
    let authored_id = view(&s).authored_rules().unwrap().id;
    assert_ne!(authored_id, board);

    let branch_id: Uuid = serde_json::from_value(
        run(&mut s, CREATE, json!({"name": "ViaCountOnly", "net": net, "pads": [pads[0].1, pads[1].1], "min_via_count": 2}))["id"].clone(),
    )
    .unwrap();
    let res = resolve_branch(view(&s), branch_id, Some(layer)).unwrap();
    assert_eq!(res.layers[0].min_provenance.rule_id, Some(authored_id));
    assert_eq!(res.layers[0].preferred_provenance.as_ref().unwrap().rule_id, Some(authored_id));
    assert_eq!(res.via.min_diameter_provenance.rule_id, Some(authored_id));
    assert_eq!(res.via.preferred_diameter_provenance.as_ref().unwrap().rule_id, Some(authored_id));
    assert_eq!(res.via.min_drill_provenance.rule_id, Some(authored_id));
    assert_eq!(res.via.preferred_drill_provenance.as_ref().unwrap().rule_id, Some(authored_id));
    assert_eq!(res.via.min_annular_ring_provenance.rule_id, Some(authored_id));
    assert_eq!(res.clearance_provenance.rule_id, Some(authored_id));
}

#[test]
fn f6_infeasible_candidates_are_excluded_from_automatic_selection() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];

    let wide_id: Uuid = serde_json::from_value(
        run(
            &mut s,
            CREATE,
            json!({
                "name": "WideInvalid",
                "net": net,
                "pads": [pads[0].1, pads[1].1],
                "min_width_nm": 1_500_000,
                "preferred_width_nm": 2_000_000,
                "preferred_via_diameter_nm": 700_000,
                "preferred_via_drill_nm": 300_000
            }),
        )["id"]
            .clone(),
    )
    .unwrap();
    let legal_id: Uuid = serde_json::from_value(
        run(
            &mut s,
            CREATE,
            json!({
                "name": "LegalSibling",
                "net": net,
                "pads": [pads[0].1, pads[1].1],
                "min_width_nm": 600_000,
                "preferred_width_nm": 900_000,
                "preferred_via_diameter_nm": 1_000_000,
                "preferred_via_drill_nm": 300_000
            }),
        )["id"]
            .clone(),
    )
    .unwrap();

    // Tighten board annular ring to 300 um: WideInvalid (700/300 -> 200 um ring) becomes infeasible;
    // LegalSibling (1000/300 -> 350 um ring) remains legal.
    run(
        &mut s,
        SET_RULES,
        json!({
            "board": board,
            "rules": RuleValues {
                min_annular_ring_nm: 300_000,
                preferred_via_diameter_nm: 1_000_000,
                preferred_via_drill_nm: 300_000,
                ..Default::default()
            }
        }),
    );

    let p0 = pads[0].2;
    let mid = Point { x_nm: (p0.x_nm + pads[1].2.x_nm) / 2, y_nm: p0.y_nm };
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [p0, mid], "width_nm": 2_000_000}));
    let track_id = view(&s).tracks()[0].id;

    for query in [
        branches_for_pad(view(&s), pads[0].0, Some(layer)).unwrap(),
        branches_for_pad_pair(view(&s), pads[0].0, pads[1].0, Some(layer)).unwrap(),
        branches_for_copper(view(&s), track_id, Some(layer)).unwrap(),
    ] {
        assert_eq!(query.selected_source, SelectedSource::Branch { branch_id: legal_id, revision: 1, name: "LegalSibling".into() });
        assert_eq!(query.selected.as_ref().unwrap().branch_id, legal_id);
        let invalid = query.candidates.iter().find(|c| c.branch_id == wide_id).expect("invalid candidate remains visible");
        assert!(!invalid.resolution.feasible);
        assert!(invalid.resolution.conflicts.iter().any(|c| c.code == "incompatible_via_annular_ring"));
    }

    // Tighten annular ring to 400 um so BOTH candidates are infeasible -> NetDefault across all queries.
    run(
        &mut s,
        SET_RULES,
        json!({
            "board": board,
            "rules": RuleValues {
                min_annular_ring_nm: 400_000,
                preferred_via_diameter_nm: 1_200_000,
                preferred_via_drill_nm: 300_000,
                ..Default::default()
            }
        }),
    );
    for query in [
        branches_for_pad(view(&s), pads[0].0, Some(layer)).unwrap(),
        branches_for_pad_pair(view(&s), pads[0].0, pads[1].0, Some(layer)).unwrap(),
        branches_for_copper(view(&s), track_id, Some(layer)).unwrap(),
    ] {
        assert_eq!(query.selected_source, SelectedSource::NetDefault);
        assert!(query.selected.is_none());
        assert_eq!(query.candidates.len(), 2);
    }
}

#[test]
fn f7_layerless_board_preserves_width_bounds_and_candidate_ordering() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    for i in 0..2 {
        run(&mut s, PLACE_RESISTOR, json!({"x_nm": i * 10_000_000, "y_nm": 0}));
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|sym| (sym.id(), sym.component)).collect();
    let def = crate::board::definition::basic_components("resistor-0402").unwrap();
    for (i, (_, component)) in symbols.iter().enumerate() {
        let part = format!("component-{component}");
        run(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({
                "component": part,
                "library": def.library,
                "definition": def.id,
                "definition_revision": def.revision,
                "mapping": {"1": "1", "2": "2"}
            }),
        );
        run(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component": part, "x_nm": i * 10_000_000, "y_nm": 5_000_000}));
    }
    run(&mut s, CONNECT_PINS, json!({"from": {"symbol": symbols[0].0, "terminal": "1"}, "to": {"symbol": symbols[1].0, "terminal": "1"}}));
    let pin0 = crate::Terminal::parse(&json!({"symbol": symbols[0].0, "terminal": "1"})).unwrap();
    let at0 = s.project().unwrap().terminal_position(pin0).unwrap();
    run(&mut s, crate::net_labels::ADD, json!({"name": "NO_SETUP_NET", "style": "local", "x_nm": at0.x_nm, "y_nm": at0.y_nm}));
    run(&mut s, INITIALIZE_BASELINE, json!({}));
    assert!(view(&s).setup().is_none());

    let info = s.execute(INSPECT, &json!({"include_uncovered_pads": true})).unwrap();
    let uncovered = info["uncovered_pads"].as_array().unwrap();
    let net: Uuid = serde_json::from_value(uncovered[0]["actual_net"].clone()).unwrap();
    let pad0 = json!({"footprint": uncovered[0]["footprint"], "pad": uncovered[0]["pad"]});
    let pad1 = json!({"footprint": uncovered[1]["footprint"], "pad": uncovered[1]["pad"]});
    let pad0_ref: PadRef = serde_json::from_value(pad0.clone()).unwrap();

    let alpha_id: Uuid = serde_json::from_value(
        run(&mut s, CREATE, json!({"name":"AlphaNarrow","net":net,"pads":[pad0,pad1],"min_width_nm":300_000,"preferred_width_nm":400_000}))["id"]
            .clone(),
    )
    .unwrap();
    let zebra_id: Uuid = serde_json::from_value(
        run(&mut s, CREATE, json!({"name":"ZebraWide","net":net,"pads":[pad0,pad1],"min_width_nm":600_000,"preferred_width_nm":1_200_000}))["id"]
            .clone(),
    )
    .unwrap();

    let zebra_res = resolve_branch(view(&s), zebra_id, None).unwrap();
    assert!(zebra_res.layers.is_empty());
    let dw = zebra_res.default_width.as_ref().expect("layerless board populates default_width");
    assert_eq!(dw.min_width_nm, 600_000);
    assert_eq!(dw.preferred_width_nm, Some(1_200_000));

    let pad_q = branches_for_pad(view(&s), pad0_ref, None).unwrap();
    assert_eq!(pad_q.selected_source, SelectedSource::Branch { branch_id: zebra_id, revision: 1, name: "ZebraWide".into() });
    assert_eq!(pad_q.candidates.iter().map(|c| c.branch_id).collect::<Vec<_>>(), vec![zebra_id, alpha_id]);
    assert_eq!(pad_q.candidates[0].effective_preferred_width_nm, Some(1_200_000));
    assert_eq!(pad_q.candidates[1].effective_preferred_width_nm, Some(400_000));

    let board = view(&s).target.board;
    let ri = s
        .execute(
            design_rules::INSPECT,
            &json!({"resolve":{"board":board,"net":net,"branch":zebra_id,"kind":"preferred_track_width_nm","mode":"live"}}),
        )
        .unwrap();
    assert_eq!(ri["level"], "branch");
    assert_eq!(ri["branch_winner"]["value_nm"], 1_200_000);
}

#[test]
fn f8_point_query_reports_multi_layer_and_shorted_island_conflicts() {
    let (mut s, net_a, pads_a, net_b, pads_b) = two_net_fixture(2, true, 0);
    let board = view(&s).target.board;
    let layers = copper_layer_ids(&s);
    let (top, bottom) = (layers[0], layers[1]);
    let net_b = net_b.expect("second persistent net");

    let branch_a: Uuid = serde_json::from_value(
        run(
            &mut s,
            CREATE,
            json!({"name":"BranchA","net":net_a,"pads":[pads_a[0].1,pads_a[1].1],"min_width_nm":500_000,"preferred_width_nm":800_000}),
        )["id"]
            .clone(),
    )
    .unwrap();
    let branch_b: Uuid = serde_json::from_value(
        run(
            &mut s,
            CREATE,
            json!({"name":"BranchB","net":net_b,"pads":[pads_b[0].1,pads_b[1].1],"min_width_nm":500_000,"preferred_width_nm":900_000}),
        )["id"]
            .clone(),
    )
    .unwrap();

    // Route NET_A on top and NET_B on bottom crossing at `cross` (via on NET_B bridges to bottom).
    let cross = Point { x_nm: pads_a[0].2.x_nm, y_nm: pads_a[0].2.y_nm + 4_000_000 };
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": top, "points": [pads_a[0].2, cross], "width_nm": 800_000}));
    let b_via_at = Point { x_nm: pads_b[0].2.x_nm, y_nm: pads_b[0].2.y_nm + 4_000_000 };
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": top, "points": [pads_b[0].2, b_via_at], "width_nm": 900_000}));
    run(&mut s, ADD_VIA, json!({"board": board, "at": b_via_at, "via_diameter_nm": 900_000, "via_drill_nm": 400_000}));
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": bottom, "points": [b_via_at, cross], "width_nm": 900_000}));

    // Omitting `layer` sees both top (NET_A) and bottom (NET_B) -> conflict, NetDefault.
    let all_layers = s.execute(ROUTE_RULES, &json!({"board": board, "at": cross})).unwrap();
    assert_eq!(all_layers["route_rules"]["selected_source"]["kind"], "net_default");
    assert!(all_layers["route_rules"].get("net").is_none());
    assert!(all_layers["route_rules"]["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "conflicting_nets"));

    // Pinning `layer` selects each layer's unambiguous branch cleanly.
    let only_top = s.execute(ROUTE_RULES, &json!({"board": board, "at": cross, "layer": top})).unwrap();
    assert_eq!(only_top["route_rules"]["selected_source"]["branch_id"], json!(branch_a));
    let only_bottom = s.execute(ROUTE_RULES, &json!({"board": board, "at": cross, "layer": bottom})).unwrap();
    assert_eq!(only_bottom["route_rules"]["selected_source"]["branch_id"], json!(branch_b));

    // Short NET_A pad directly to NET_B pad on top in the board snapshot: querying at
    // pads_a[0].2 must NOT bypass the island conflict check by hitting the pad first.
    let mut shorted_proj = (*s.snapshot().unwrap()).clone();
    let board_mut = Arc::make_mut(&mut shorted_proj.board);
    board_mut.tracks.push(crate::board::track::Track {
        id: Uuid::from_u128(0x5407_0002),
        locked: false,
        layer: top,
        start: pads_a[0].2,
        end: pads_b[0].2,
        width_nm: 250_000,
    });
    board_mut.tracks.sort_by_key(|t| t.id);
    let mut shorted_session = Session::default();
    shorted_session.open_snapshot(Arc::new(shorted_proj));
    let shorted_pad = shorted_session.execute(ROUTE_RULES, &json!({"board": board, "at": pads_a[0].2, "layer": top})).unwrap();
    assert_eq!(shorted_pad["route_rules"]["selected_source"]["kind"], "net_default");
    assert!(shorted_pad["route_rules"].get("net").is_none());
    assert!(shorted_pad["route_rules"]["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "conflicting_nets"));
}

#[test]
fn f9_exact_decimal_ipc2221_boundaries_never_round_below_requirement() {
    // 2540 nm = 0.1 mil thickness, 254_000 nm = 10 mil width -> exact 1.0 sq mil area.
    // At rise = 1 K, outer capacity is exactly 0.048 A and inner capacity is exactly 0.024 A.
    assert_eq!(power::ipc2221_min_width_nm_exact("0.048", 2_540, "1", CopperClass::Outer), Some(254_000));
    assert_eq!(power::ipc2221_min_width_nm_exact("0.048000000000000001", 2_540, "1", CopperClass::Outer), Some(254_001));
    assert_eq!(power::ipc2221_min_width_nm_exact("0.024", 2_540, "1", CopperClass::Inner), Some(254_000));
    assert_eq!(power::ipc2221_min_width_nm_exact("0.024000000000000001", 2_540, "1", CopperClass::Inner), Some(254_001));

    // End-to-end through stored NetBranch resolution (0.048000000000000001 A rounds to same f64 as 0.048).
    let (mut s, net, pads) = four_pad_net_fixture(2);
    configure_copper_strata(&mut s, |_, stratum| {
        stratum["thickness_nm"] = json!(2_540);
        stratum["thickness_basis"] = json!("nominal");
    });
    let id: Uuid = serde_json::from_value(
        run(
            &mut s,
            CREATE,
            json!({
                "name": "ExactBoundary",
                "net": net,
                "pads": [pads[0].1, pads[1].1],
                "current_a": "0.048000000000000001",
                "temp_rise_k": "1"
            }),
        )["id"]
            .clone(),
    )
    .unwrap();
    let res = resolve_branch(view(&s), id, None).unwrap();
    assert_eq!(res.layers[0].derivation.as_ref().unwrap().derived_min_width_nm, Some(254_001));
    assert_eq!(res.layers[0].min_width_nm, 254_001);

    // Exact conservative parallel via count: at 300 um drill and 10 K, exact pessimistic 20 um
    // barrel capacity is 1.60009764902739832594... A. Both strings below parse to the same f64,
    // yet exact verification keeps <= capacity at 1 via and pushes > capacity up to 2 vias.
    let (c_below, _) = power::ipc2221_min_via_count_exact("1.600097649027398325", 300_000, "10").unwrap();
    let (c_above, _) = power::ipc2221_min_via_count_exact("1.600097649027398326", 300_000, "10").unwrap();
    assert_eq!(c_below, 1);
    assert_eq!(c_above, 2);
}

#[test]
fn f10_copper_selector_refuses_boards_with_teardrops() {
    use crate::{
        ADD_DRAWING,
        board::{
            setup::LayerPurpose,
            teardrop::{EDIT_TEARDROPS, Length, Parameters, Record, UNSUPPORTED},
        },
    };

    let (mut s, net, pads) = four_pad_net_fixture(2);
    let board = view(&s).target.board;
    let outline = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [(-10_000_000, -10_000_000), (60_000_000, -10_000_000), (60_000_000, 60_000_000), (-10_000_000, 60_000_000)]
        .map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    run(&mut s, ADD_DRAWING, json!({"board": board, "layer": outline, "points": corners, "closed": true}));
    let layer = copper_layer_ids(&s)[0];

    let p0 = pads[0].2;
    let via_at = Point { x_nm: p0.x_nm + 3_000_000, y_nm: p0.y_nm };
    run(&mut s, ADD_VIA, json!({"board": board, "at": via_at, "via_diameter_nm": 800_000, "via_drill_nm": 400_000}));
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [p0, via_at], "width_nm": 250_000}));
    let via_id = view(&s).vias()[0].id;
    let track_id = view(&s).tracks()[0].id;

    let record = Record {
        id: Uuid::from_u128(0x7ea2),
        via: via_id,
        track: track_id,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 100, max_width_nm: None },
    };
    run(&mut s, EDIT_TEARDROPS, json!({"board": board, "edits": {"add": [record], "remove": []}}));
    assert_eq!(view(&s).teardrops().len(), 1);

    let expected = crate::CommandError::Unavailable(UNSUPPORTED.into());
    assert_eq!(branches_for_copper(view(&s), track_id, Some(layer)), Err(expected.clone()));
    assert_eq!(s.execute(ROUTE_RULES, &json!({"board": board, "copper": track_id, "layer": layer})), Err(expected.clone()));
    assert_eq!(s.execute(ROUTE_RULES, &json!({"board": board, "at": via_at, "layer": layer})), Err(expected));

    // Removing the teardrop restores copper queries cleanly (with or without branches).
    run(&mut s, EDIT_TEARDROPS, json!({"board": board, "edits": {"add": [], "remove": [record.id]}}));
    run(&mut s, CREATE, json!({"name": "PostTeardrop", "net": net, "pads": [pads[0].1, pads[1].1], "min_width_nm": 200_000}));
    let ok = s.execute(ROUTE_RULES, &json!({"board": board, "copper": track_id, "layer": layer})).unwrap();
    assert_eq!(ok["route_rules"]["selected_source"]["kind"], "branch");
}

#[test]
fn temp_rise_falls_back_to_authored_net_then_net_class_without_guessing_conflicts() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    configure_copper_strata(&mut s, |_, stratum| {
        stratum["thickness_nm"] = json!(35_000);
        stratum["thickness_basis"] = json!("nominal");
    });
    let project_id = s.project().unwrap().id();
    let net_scope = s.project().unwrap().net_scope();

    run(&mut s, net_classes::CREATE, json!({"name": "PowerA", "rules": {}}));
    run(&mut s, net_classes::CREATE, json!({"name": "PowerB", "rules": {}}));
    let class_a = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "PowerA").unwrap().id;
    let class_b = s.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "PowerB").unwrap().id;
    run(
        &mut s,
        crate::nets::SET_CLASSES,
        json!({"target":{"kind":"persistent","project":project_id,"scope":net_scope,"net":net},"classes":[class_a, class_b]}),
    );

    let set_intent = |s: &mut Session, target: Value, intent: Value| {
        run(s, crate::nets::intent::SET, json!({"version": 1, "target": target, "intent": intent}));
    };
    let net_target = json!({"kind":"net","address":{"project":project_id,"scope":net_scope,"net":net}});
    let class_target = |class: Uuid| json!({"kind":"net_class","project":project_id,"class":class});

    // Branch with current_a = 5 A and no temp_rise_k.
    let branch_no_rise: Uuid = serde_json::from_value(
        run(&mut s, CREATE, json!({"name": "InheritRise", "net": net, "pads": [pads[0].1, pads[1].1], "current_a": "5"}))["id"].clone(),
    )
    .unwrap();
    // Branch with explicit temp_rise_k = 20 K.
    let branch_own_rise: Uuid = serde_json::from_value(
        run(&mut s, CREATE, json!({"name": "OwnRise", "net": net, "pads": [pads[2].1, pads[3].1], "current_a": "5", "temp_rise_k": "20"}))["id"]
            .clone(),
    )
    .unwrap();

    // 1. Neither net nor classes declare rise -> incomplete_intent.
    let res0 = resolve_branch(view(&s), branch_no_rise, None).unwrap();
    let d0 = res0.layers[0].derivation.as_ref().unwrap();
    assert!(d0.incomplete_intent);
    assert_eq!(d0.temp_rise_k, None);
    assert_eq!(d0.temp_rise_source, None);

    // 2. Single declaring class (10 K) -> inherited as NetClass.
    set_intent(&mut s, class_target(class_a), json!({"allowed_temperature_rise":{"value":"10","unit":"K"}}));
    let res_cls = resolve_branch(view(&s), branch_no_rise, None).unwrap();
    let d_cls = res_cls.layers[0].derivation.as_ref().unwrap();
    assert!(!d_cls.incomplete_intent);
    assert_eq!(d_cls.temp_rise_k.as_deref(), Some("10"));
    assert_eq!(d_cls.temp_rise_source, Some(TempRiseSource::NetClass));
    assert_eq!(d_cls.derived_min_width_nm, Some(2_765_522));

    // 3. Conflicting class rises (10 K vs 15 K) -> never guess, reports incomplete_intent.
    set_intent(&mut s, class_target(class_b), json!({"allowed_temperature_rise":{"value":"15","unit":"K"}}));
    let res_conflict = resolve_branch(view(&s), branch_no_rise, None).unwrap();
    let d_conflict = res_conflict.layers[0].derivation.as_ref().unwrap();
    assert!(d_conflict.incomplete_intent);
    assert_eq!(d_conflict.temp_rise_k, None);
    assert_eq!(d_conflict.temp_rise_source, None);

    // 4. Authored net rise (10 K) overrides conflicting classes -> Net source.
    set_intent(&mut s, net_target, json!({"allowed_temperature_rise":{"value":"10","unit":"K"}}));
    let res_net = resolve_branch(view(&s), branch_no_rise, None).unwrap();
    let d_net = res_net.layers[0].derivation.as_ref().unwrap();
    assert!(!d_net.incomplete_intent);
    assert_eq!(d_net.temp_rise_k.as_deref(), Some("10"));
    assert_eq!(d_net.temp_rise_source, Some(TempRiseSource::Net));
    assert_eq!(d_net.derived_min_width_nm, Some(2_765_522));

    // 5. Explicit branch temp_rise_k (20 K) overrides both net (10 K) and class rises -> Branch source.
    let res_branch = resolve_branch(view(&s), branch_own_rise, None).unwrap();
    let d_branch = res_branch.layers[0].derivation.as_ref().unwrap();
    assert!(!d_branch.incomplete_intent);
    assert_eq!(d_branch.temp_rise_k.as_deref(), Some("20"));
    assert_eq!(d_branch.temp_rise_source, Some(TempRiseSource::Branch));
    assert!(d_branch.derived_min_width_nm.unwrap() < d_net.derived_min_width_nm.unwrap());
}

#[test]
fn rules_inspect_branch_min_track_width_without_net_returns_value_and_derived() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    configure_copper_strata(&mut s, |_, stratum| {
        stratum["thickness_nm"] = json!(35_000);
        stratum["thickness_basis"] = json!("nominal");
    });
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];
    let branch_id: Uuid = serde_json::from_value(
        run(
            &mut s,
            CREATE,
            json!({
                "name": "PowerBranch",
                "net": net,
                "pads": [pads[0].1, pads[1].1],
                "current_a": "5",
                "temp_rise_k": "10"
            }),
        )["id"]
            .clone(),
    )
    .unwrap();

    let expected = resolve_branch(view(&s), branch_id, Some(layer)).unwrap();
    let inspected = s
        .execute(
            design_rules::INSPECT,
            &json!({"resolve": {"board": board, "branch": branch_id, "layer": layer, "kind": "min_track_width_nm", "mode": "live"}}),
        )
        .unwrap();

    assert_eq!(inspected["level"], "branch");
    assert_eq!(inspected["value_nm"], json!(expected.layers[0].min_width_nm));
    assert!(inspected["derived"].is_object());
    assert_eq!(inspected["derived"]["derived_min_width_nm"], json!(expected.layers[0].derivation.as_ref().unwrap().derived_min_width_nm));
}

#[test]
fn inherited_current_floor_survives_branch_preview_inspection_and_contact() {
    for class_owner in [false, true] {
        let (mut s, net, pads) = four_pad_net_fixture(2);
        configure_copper_strata(&mut s, |_, stratum| {
            stratum["thickness_nm"] = json!(35_000);
            stratum["thickness_basis"] = json!("nominal");
        });
        let board = view(&s).target.board;
        let layer = copper_layer_ids(&s)[0];
        let project = s.project().unwrap().id();
        let scope = s.project().unwrap().net_scope();
        let end = Point { x_nm: pads[0].2.x_nm, y_nm: pads[0].2.y_nm + 4_000_000 };
        run(&mut s, ADD_TRACKS, json!({"board":board,"layer":layer,"points":[pads[0].2,end],"width_nm":800_000}));
        let contact = view(&s).tracks()[0].id;
        let target = if class_owner {
            run(&mut s, net_classes::CREATE, json!({"name":"ClassCurrent","rules":{}}));
            let class = s.project().unwrap().net_classes().definitions[0].id;
            run(
                &mut s,
                crate::nets::SET_CLASSES,
                json!({"target":{"kind":"persistent","project":project,"scope":scope,"net":net},"classes":[class]}),
            );
            json!({"kind":"net_class","project":project,"class":class})
        } else {
            json!({"kind":"net","address":{"project":project,"scope":scope,"net":net}})
        };
        run(
            &mut s,
            crate::nets::intent::SET,
            json!({"version":1,"target":target,"intent":{
                "maximum_continuous_current":{"value":"5","unit":"A"},"allowed_temperature_rise":{"value":"10","unit":"K"}
            }}),
        );
        let mut query = json!({"resolve":{"board":board,"net":net,"layer":layer,"kind":"min_track_width_nm","mode":"live"}});
        let ordinary = s.execute(design_rules::INSPECT, &query).unwrap();
        assert_eq!(ordinary["value_nm"], 2_765_522);
        let mut input = json!({"name":"Undersized","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":800_000});
        let mut operation = input.clone();
        operation["op"] = json!("create");
        let preview = run(&mut s, APPLY, json!({"dry_run":true,"operations":[operation]}));
        let projected = &preview["operations"][0]["resolution"];
        assert_eq!(projected["feasible"], false);
        assert_eq!(projected["layers"][0]["inherited_derivation"], ordinary["derived"]);
        query["resolve"]["branch"] = run(&mut s, CREATE, input.clone())["id"].clone();
        let inspected = s.execute(design_rules::INSPECT, &query).unwrap();
        assert_eq!(inspected["value_nm"], ordinary["value_nm"]);
        assert_eq!(inspected["derived"], ordinary["derived"]);
        assert_eq!(inspected["level"], if class_owner { "class" } else { "net" });
        input.as_object_mut().unwrap().remove("preferred_width_nm");
        input["name"] = json!("SmallerTarget");
        input["current_a"] = json!("1");
        let smaller = run(&mut s, CREATE, input);
        query["resolve"]["branch"] = smaller["id"].clone();
        let sized = s.execute(design_rules::INSPECT, &query).unwrap();
        assert_eq!(sized["value_nm"], ordinary["value_nm"]);
        assert_eq!(sized["derived"]["source"], ordinary["derived"]["source"]);
        assert_eq!(sized["derived"]["branch_derivation"]["current_a"], "1");
        let copper = branches_for_copper(view(&s), contact, Some(layer)).unwrap();
        assert_eq!(copper.selected_source, SelectedSource::NetDefault);
        assert_eq!(copper.candidates.len(), 2);
        assert!(copper.candidates.iter().all(|c| c.status == CandidateStatus::BelowMinimum && c.effective_min_width_nm == 2_765_522));
        let pad = branches_for_pad(view(&s), pads[0].0, Some(layer)).unwrap();
        assert_eq!(json!(pad.selected.unwrap().branch_id), smaller["id"]);
    }
}

#[test]
fn separate_same_net_point_hits_require_layer_until_joined() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let board = view(&s).target.board;
    let layers = copper_layer_ids(&s);
    let (top, bottom) = (layers[0], layers[1]);
    run(&mut s, CREATE, json!({"name":"Crossing","net":net,"pads":[pads[0].1,pads[1].1],"min_width_nm":500_000}));
    let cross = Point { x_nm: pads[0].2.x_nm, y_nm: pads[0].2.y_nm + 4_000_000 };
    let far = Point { x_nm: pads[1].2.x_nm, y_nm: cross.y_nm };
    run(&mut s, ADD_TRACKS, json!({"board":board,"layer":top,"points":[pads[0].2,cross],"width_nm":800_000}));
    run(&mut s, ADD_TRACKS, json!({"board":board,"layer":top,"points":[pads[1].2,far],"width_nm":800_000}));
    run(&mut s, ADD_VIA, json!({"board":board,"at":far,"via_diameter_nm":900_000,"via_drill_nm":400_000}));
    run(&mut s, ADD_TRACKS, json!({"board":board,"layer":bottom,"points":[far,cross],"width_nm":200_000}));
    let hits = branches_for_point(view(&s), cross, None).unwrap();
    assert_eq!(hits.net, Some(net));
    assert_eq!(hits.selected_source, SelectedSource::NetDefault);
    assert!(hits.candidates.is_empty());
    assert_eq!(hits.warnings[0].code, "ambiguous_contact");
    assert_eq!(branches_for_point(view(&s), cross, Some(top)).unwrap().candidates[0].status, CandidateStatus::UnfinishedCompatible);
    assert_eq!(branches_for_point(view(&s), cross, Some(bottom)).unwrap().candidates[0].status, CandidateStatus::BelowMinimum);
    run(&mut s, ADD_VIA, json!({"board":board,"at":cross,"via_diameter_nm":900_000,"via_drill_nm":400_000}));
    let joined = branches_for_point(view(&s), cross, None).unwrap();
    assert_eq!(joined.candidates[0].status, CandidateStatus::CompletedCompatible);
    assert!(joined.selected.is_some());
}

#[test]
fn omitted_land_barrel_connects_a_stub_and_completed_route() {
    use crate::board::{
        padstack::{LayerFeature, SET_PAD_PROPERTIES, tests::route_edit_fixture},
        track::tests::{copper_layers, route},
    };
    let mut s = route_edit_fixture();
    let fp = view(&s).footprints().next().unwrap();
    let (from, to) = (fp.pads[0].center, fp.pads[1].center);
    let id = fp.id.clone();
    let mut properties = view(&s).pad_properties(&id, "1").unwrap().effective.clone();
    properties.adopt_legacy_stack();
    properties.pad_stack.as_mut().unwrap().copper[0].feature = LayerFeature::Omitted;
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint":id,"pad":"1","properties":properties}));
    let symbol = s.project().unwrap().symbols[0].id();
    let pin = json!({"symbol":symbol,"terminal":"1"});
    run(&mut s, CONNECT_PINS, json!({"from":pin,"to":{"symbol":symbol,"terminal":"2"}}));
    let at = s.project().unwrap().terminal_position(crate::Terminal::parse(&pin).unwrap()).unwrap();
    run(&mut s, crate::net_labels::ADD, json!({"name":"BARREL","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    run(&mut s, INITIALIZE_BASELINE, json!({}));
    let back = copper_layers(&s)[1];
    assert!(view(&s).footprint(&id).unwrap().pads[0].copper_land_on(back).is_none());
    let info = s.execute(INSPECT, &json!({"include_uncovered_pads":true})).unwrap();
    let net = &info["uncovered_pads"][0]["actual_net"];
    let branch =
        run(&mut s, CREATE, json!({"name":"Barrel","net":net,"pads":[{"footprint":id,"pad":"1"},{"footprint":id,"pad":"2"}],"min_via_count":2}));
    let tip = Point { x_nm: from.x_nm, y_nm: from.y_nm + 3_000_000 };
    route(&mut s, back, &[from, tip]).unwrap();
    let stub = view(&s).tracks()[0].id;
    for status in [CandidateStatus::UnfinishedCompatible, CandidateStatus::CompletedCompatible] {
        if status == CandidateStatus::CompletedCompatible {
            route(&mut s, back, &[from, to]).unwrap();
        }
        for query in [branches_for_copper(view(&s), stub, Some(back)).unwrap(), branches_for_point(view(&s), tip, Some(back)).unwrap()] {
            assert_eq!(json!(query.selected.unwrap().branch_id), branch["id"]);
            assert_eq!(query.candidates[0].status, status);
        }
        assert_eq!(json!(branches_for_point(view(&s), from, Some(back)).unwrap().selected.unwrap().branch_id), branch["id"]);
    }
}

#[test]
fn verified_direct_pad_tie_stops_traversal_but_a_routed_bridge_shorts() {
    use crate::board::{pad_groups::Group, track::Track};
    let (mut s, net, pads, _, _) = two_net_fixture(2, true, 0);
    let layer = copper_layer_ids(&s)[0];
    let branch = run(&mut s, CREATE, json!({"name":"Feed","net":net,"pads":[pads[0].1,pads[2].1],"min_via_count":2}));
    let mut project = (*s.snapshot().unwrap()).clone();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints()[2].key().unwrap();
    let def = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    let half = def.pads[0].width_nm / 2;
    def.pads[0].center = Point { x_nm: -half, y_nm: 0 };
    def.pads[1].center = Point { x_nm: half, y_nm: 0 };
    def.net_ties = vec![Group { id: "tie".into(), pads: vec!["1".into(), "2".into()] }];
    let target = project.board_target().unwrap();
    let fp = project.board_view(target).unwrap().footprint(pads[2].1["footprint"].as_str().unwrap()).unwrap();
    let (a, b) = (fp.pads[0].center, fp.pads[1].center);
    let tip = Point { x_nm: a.x_nm - 2_000_000, ..a };
    let id = Uuid::from_u128(1);
    Arc::make_mut(&mut project.board).tracks.push(Track { id, locked: false, layer, start: tip, end: a, width_nm: 200_000 });
    let v = project.board_view(target).unwrap();
    for result in [branches_for_copper(v, id, Some(layer)).unwrap(), branches_for_point(v, tip, Some(layer)).unwrap()] {
        assert_eq!(result.net, Some(net));
        assert_eq!(json!(result.selected.unwrap().branch_id), branch["id"]);
    }
    Arc::make_mut(&mut project.board).tracks.push(Track { id: Uuid::from_u128(2), locked: false, layer, start: a, end: b, width_nm: 200_000 });
    let v = project.board_view(target).unwrap();
    for result in [branches_for_copper(v, id, Some(layer)).unwrap(), branches_for_point(v, tip, Some(layer)).unwrap()] {
        assert_eq!(result.selected_source, SelectedSource::NetDefault);
        assert_eq!(result.warnings[0].code, "conflicting_nets");
    }
}

#[test]
fn changed_pad_and_pair_report_the_original_branch() {
    let (mut s, net, pads, other, _) = two_net_fixture(2, true, 0);
    let changed = pads[2].0;
    let row = run(&mut s, CREATE, json!({"name":"Stale","net":net,"pads":[pads[0].1,pads[2].1],"min_via_count":2}));
    for (mapping, expected, reason) in [(json!({"2":"2"}), None, "PadUnassigned"), (json!({"1":"2","2":"1"}), other, "PadNetChanged")] {
        let mut project = (*s.snapshot().unwrap()).clone();
        let fp = Arc::make_mut(&mut project.board).footprints_mut().iter_mut().find(|fp| fp.id == changed.footprint_id()).unwrap();
        fp.mapping = Some(crate::board::parse_mapping(&mapping).unwrap());
        let v = project.board_view(project.board_target().unwrap()).unwrap();
        let single = branches_for_pad(v, changed, None).unwrap();
        assert_eq!(single.net, expected);
        let point = branches_for_point(v, pads[2].2, None).unwrap();
        assert_eq!(point.net, expected);
        let mut session = Session::default();
        session.open_snapshot(Arc::new(project.clone()));
        let reply = session.execute(ROUTE_RULES, &json!({"board": v.target.board, "at":pads[2].2})).unwrap();
        assert_eq!(reply["route_rules"]["warnings"], json!(point.warnings));
        for result in
            [single, point, branches_for_pad_pair(v, changed, pads[0].0, None).unwrap(), branches_for_pad_pair(v, pads[0].0, changed, None).unwrap()]
        {
            assert_eq!(result.warnings.len(), 1);
            assert_eq!(result.selected_source, SelectedSource::NetDefault);
            assert!(result.candidates.is_empty());
            let warning = &result.warnings[0];
            assert_eq!(warning.code, "needs_review");
            assert_eq!(json!(warning.branch_id), row["id"]);
            assert!(warning.reasons.iter().any(|r| r["kind"] == reason && r["pad"] == pads[2].1 && r["actual_net"] == json!(expected)));
        }
        assert!(branches_for_pad_pair(v, changed, pads[1].0, None).unwrap().warnings.is_empty());
    }
}

#[test]
fn inactive_explicit_via_net_assignment_fails_closed_as_unresolved() {
    let (mut s, net, pads) = four_pad_net_fixture(2);
    let board = view(&s).target.board;
    let layer = copper_layer_ids(&s)[0];
    let p0 = pads[0].2;
    let mid = Point { x_nm: p0.x_nm + 3_000_000, y_nm: p0.y_nm };
    let isolated_at = Point { x_nm: p0.x_nm + 15_000_000, y_nm: p0.y_nm + 15_000_000 };

    run(
        &mut s,
        CREATE,
        json!({
            "name": "MainTrunk",
            "net": net,
            "pads": [pads[0].1, pads[1].1],
            "preferred_width_nm": 2_000_000,
            "min_width_nm": 1_500_000
        }),
    );
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [p0, mid], "width_nm": 2_000_000}));
    run(&mut s, ADD_VIA, json!({"board": board, "at": mid, "via_diameter_nm": 800_000, "via_drill_nm": 400_000}));
    run(&mut s, ADD_VIA, json!({"board": board, "at": isolated_at, "via_diameter_nm": 800_000, "via_drill_nm": 400_000}));

    let track_id = view(&s).tracks()[0].id;
    let touching_via_id = view(&s).vias().iter().find(|v| v.at == mid).unwrap().id;
    let isolated_via_id = view(&s).vias().iter().find(|v| v.at == isolated_at).unwrap().id;

    // Assign an inactive (non-existent) explicit NetAddress to both vias.
    let inactive_addr = crate::nets::NetAddress {
        project: s.project().unwrap().id(),
        scope: s.project().unwrap().net_scope(),
        net: Uuid::from_u128(0xdead_beef_0001),
    };
    let mut proj = s.project().unwrap().clone();
    let board_mut = Arc::make_mut(&mut proj.board);
    for v in &mut board_mut.vias {
        if v.id == touching_via_id || v.id == isolated_via_id {
            v.net_assignment = Some(inactive_addr);
        }
    }
    let mut test_session = Session::default();
    test_session.open_snapshot(Arc::new(proj));

    // 1. Touching via + branch pad/track must fail closed as unresolved (not select MainTrunk).
    let res_track = branches_for_copper(view(&test_session), track_id, Some(layer)).unwrap();
    assert_eq!(res_track.selected_source, SelectedSource::NetDefault);
    assert!(res_track.candidates.is_empty());
    assert!(res_track.warnings.iter().any(|w| w.code == "unresolved_net"));

    let res_point = branches_for_point(view(&test_session), mid, Some(layer)).unwrap();
    assert_eq!(res_point.selected_source, SelectedSource::NetDefault);
    assert!(res_point.candidates.is_empty());
    assert!(res_point.warnings.iter().any(|w| w.code == "unresolved_net"));

    // 2. copper_component_memberships also fails closed for the unresolved island.
    let members = copper_component_memberships(view(&test_session), track_id, Some(layer)).unwrap();
    assert!(members.is_empty());

    // 3. Isolated inactive-assigned via fails closed as unresolved (not silent Unassigned).
    let res_isolated = branches_for_copper(view(&test_session), isolated_via_id, None).unwrap();
    assert_eq!(res_isolated.selected_source, SelectedSource::NetDefault);
    assert!(res_isolated.candidates.is_empty());
    assert!(res_isolated.warnings.iter().any(|w| w.code == "unresolved_net"));
}
