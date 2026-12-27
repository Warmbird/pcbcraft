//! Comprehensive tests for Net Branch sizing resolution and contact-aware queries.
use super::{
    APPLY, BranchHealth, CREATE, CandidateStatus, INSPECT, PadRef, SelectedSource,
    resolve::{branches_for_copper, branches_for_pad, branches_for_pad_pair, resolve_branch},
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
    design_rules,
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
        run(
            &mut s,
            PLACE_ASSIGNED_FOOTPRINT,
            json!({"component": part, "x_nm": i * 10_000_000, "y_nm": 5_000_000}),
        );
    }
    // Wire pin 1 of all 4 resistors into a single 4-pad persistent net.
    for pair in symbols.windows(2) {
        run(
            &mut s,
            CONNECT_PINS,
            json!({"from": {"symbol": pair[0].0, "terminal": "1"}, "to": {"symbol": pair[1].0, "terminal": "1"}}),
        );
    }
    let pin0 = crate::Terminal::parse(&json!({"symbol": symbols[0].0, "terminal": "1"})).unwrap();
    let at0 = s.project().unwrap().terminal_position(pin0).unwrap();
    run(&mut s, crate::net_labels::ADD, json!({"name": "PWR_MAIN", "style": "local", "x_nm": at0.x_nm, "y_nm": at0.y_nm}));
    run(
        &mut s,
        INITIALIZE_BOARD_SETUP,
        json!({"copper_layers": copper_layers, "resolve_existing_footprints": true}),
    );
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

    let outer_expected = power::ipc2221_min_width_nm(5.0, 35_000, 10.0, CopperClass::Outer).unwrap();
    let inner_expected = power::ipc2221_min_width_nm(5.0, 35_000, 10.0, CopperClass::Inner).unwrap();
    // Exact IPC-2221A inversion sanity: outer ~2.778 mm, inner ~7.227 mm; never rounds below 5 A.
    assert!((2_770_000..=2_790_000).contains(&outer_expected), "outer={outer_expected}");
    assert!((7_220_000..=7_240_000).contains(&inner_expected), "inner={inner_expected}");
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
    let crate::board::power::voltage_drop::BarrelCapacity::Range { pessimistic_a, optimistic_a } =
        via_barrel_capacity_bounds_a(300_000, 10.0)
    else {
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
        .execute(
            design_rules::INSPECT,
            &json!({"resolve":{"board":board,"net":net,"branch":branch_id,"kind":"clearance_nm","mode":"live"}}),
        )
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
    let b_wide: Uuid = serde_json::from_value(
        run(&mut s, CREATE, json!({"name":"Zeta","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":2_000_000,"min_width_nm":1_000_000}))["id"]
            .clone(),
    )
    .unwrap();
    // B_high_min: pref 1.0 mm, min 0.9 mm, pads [0, 1]
    let b_high_min: Uuid = serde_json::from_value(
        run(&mut s, CREATE, json!({"name":"Beta","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":1_000_000,"min_width_nm":900_000}))["id"]
            .clone(),
    )
    .unwrap();
    // B_alpha: pref 1.0 mm, min 0.5 mm, name "Alpha", pads [0, 2]
    let b_alpha: Uuid = serde_json::from_value(
        run(&mut s, CREATE, json!({"name":"Alpha","net":net,"pads":[pads[0].1,pads[2].1],"preferred_width_nm":1_000_000,"min_width_nm":500_000}))["id"]
            .clone(),
    )
    .unwrap();
    // Two ties on pref (1.0 mm), min (0.5 mm), and name ("Gamma") -> ascending UUID breaks tie.
    let b_tie1: Uuid = serde_json::from_value(
        run(&mut s, CREATE, json!({"name":"Gamma","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":1_000_000,"min_width_nm":500_000}))["id"]
            .clone(),
    )
    .unwrap();
    let b_tie2: Uuid = serde_json::from_value(
        run(&mut s, CREATE, json!({"name":"Gamma","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":1_000_000,"min_width_nm":500_000}))["id"]
            .clone(),
    )
    .unwrap();
    let (tie_lo, tie_hi) = if b_tie1 < b_tie2 { (b_tie1, b_tie2) } else { (b_tie2, b_tie1) };

    let res = branches_for_pad(view(&s), pads[0].0, Some(layer)).unwrap();
    let ordered: Vec<Uuid> = res.candidates.iter().map(|c| c.branch_id).collect();
    assert_eq!(ordered, vec![b_wide, b_high_min, b_alpha, tie_lo, tie_hi]);
    assert_eq!(
        res.selected_source,
        SelectedSource::Branch { branch_id: b_wide, revision: 1, name: "Zeta".into() }
    );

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
        run(&mut s, CREATE, json!({"name":"StaleWide","net":net,"pads":[pads[0].1,pads[3].1],"preferred_width_nm":2_500_000,"min_width_nm":1_500_000}))["id"]
            .clone(),
    )
    .unwrap();
    let healthy_id: Uuid = serde_json::from_value(
        run(&mut s, CREATE, json!({"name":"HealthyNarrow","net":net,"pads":[pads[0].1,pads[1].1],"preferred_width_nm":800_000,"min_width_nm":500_000}))["id"]
            .clone(),
    )
    .unwrap();

    // Remove the footprint of pads[3] to make StaleBranch needs_review (PadMissing).
    let fp3 = pads[3].1["footprint"].as_str().unwrap().to_owned();
    run(&mut s, crate::DELETE_FOOTPRINTS, json!({"board": board, "footprints": [fp3]}));

    // net_branches.inspect(resolve: true) reports needs_review + resolution.
    let inspected = s.execute(INSPECT, &json!({"net": net, "resolve": true})).unwrap();
    let stale_entry = inspected["net_branches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == json!(stale_id))
        .unwrap();
    assert_eq!(stale_entry["health"], "needs_review");
    assert_eq!(stale_entry["resolution"]["health"], "needs_review");
    assert!(!stale_entry["review_reasons"].as_array().unwrap().is_empty());

    // Automatic selection at pads[0] excludes StaleWide (even though it's wider) with a warning,
    // and selects HealthyNarrow instead.
    let pad_res = branches_for_pad(view(&s), pads[0].0, Some(layer)).unwrap();
    assert_eq!(
        pad_res.selected_source,
        SelectedSource::Branch { branch_id: healthy_id, revision: 1, name: "HealthyNarrow".into() }
    );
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
    assert_eq!(
        half_res.selected_source,
        SelectedSource::Branch { branch_id: trunk_id, revision: 1, name: "MainTrunk".into() }
    );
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
    run(&mut s, ADD_VIA, json!({"board": board, "at": mid01, "diameter_nm": 800_000, "drill_nm": 400_000}));
    let via_id = view(&s).vias()[0].id;
    let via_res = branches_for_copper(view(&s), via_id, None).unwrap();
    assert_eq!(
        via_res.selected_source,
        SelectedSource::Branch { branch_id: trunk_id, revision: 1, name: "MainTrunk".into() }
    );
    assert_eq!(via_res.candidates[0].status, CandidateStatus::UnfinishedCompatible);

    // 3. Complete the trunk (merge islands by routing mid01 -> p1 -> p2 at 2.0 mm).
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [mid01, p1], "width_nm": 2_000_000}));
    run(&mut s, ADD_TRACKS, json!({"board": board, "layer": layer, "points": [p1, p2], "width_nm": 2_000_000}));
    let p1_p2_track_id = view(&s).tracks().iter().find(|t| t.end == p2 || t.start == p2).unwrap().id;

    let completed_res = branches_for_copper(view(&s), trunk_track_id, Some(layer)).unwrap();
    assert_eq!(
        completed_res.selected_source,
        SelectedSource::Branch { branch_id: trunk_id, revision: 1, name: "MainTrunk".into() }
    );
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
    assert_eq!(
        comp_vs_unfin.selected_source,
        SelectedSource::Branch { branch_id: ext_id, revision: 1, name: "ExtUnfinished".into() }
    );
    assert_eq!(comp_vs_unfin.candidates[0].status, CandidateStatus::UnfinishedCompatible);
    assert_eq!(comp_vs_unfin.candidates[1].branch_id, trunk_id);
    assert_eq!(comp_vs_unfin.candidates[1].status, CandidateStatus::CompletedCompatible);

    // 5. Recompute after split: delete p1 -> p2 track so pad 2 disconnects from trunk_track_id.
    run(&mut s, DELETE_TRACKS, json!({"board": board, "tracks": [p1_p2_track_id]}));
    let after_split = branches_for_copper(view(&s), trunk_track_id, Some(layer)).unwrap();
    // MainTrunk is unfinished again (pads[2] is off component) and ExtUnfinished has no member on component.
    assert_eq!(
        after_split.selected_source,
        SelectedSource::Branch { branch_id: trunk_id, revision: 1, name: "MainTrunk".into() }
    );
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
