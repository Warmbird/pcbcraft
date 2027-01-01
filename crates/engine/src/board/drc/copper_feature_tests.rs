//! Optional minimum connection width and copper sliver rules: pour necks, pad-to-pour necks,
//! ring pinches, isolated strips, sharp protruding wedges, mask-layer exclusion, inner layers,
//! persistence, request overrides, read-only guarantee and resumable `CheckJob` parity.
use super::*;
use crate::board::{
    drawing::ADD_DRAWING,
    fill::REFILL_ZONES,
    rules::Values,
    setup::LayerPurpose,
    track::tests::{copper_layers, view},
    zones::{ADD_ZONE, Connection, Options},
};
use crate::persistence::{decode_documents, encode_documents};
use crate::{ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, SET_RULES};
use serde_json::json;

const MM: i64 = 1_000_000;

/// A four-layer board with a closed `width_nm × height_nm` outline and one net target for zones.
fn board_with_net_sized(width_nm: i64, height_nm: i64) -> (Session, serde_json::Value) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let pts = [[0, 0], [width_nm, 0], [width_nm, height_nm], [0, height_nm]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_DRAWING, &json!({"layer":outline_layer,"points":pts,"closed":true,"expected_revision":s.revision()})).unwrap();
    // Place two resistors on the far side of the board and connect their pin 1 so they share a net.
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":10 * MM,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|sym| sym.id()).collect();
    s.apply(
        crate::CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    let components: Vec<_> = s.project().unwrap().components().map(|c| c.id()).collect();
    let definition = crate::board::definition::basic_components("resistor-0603").unwrap();
    for (idx, component) in components.into_iter().enumerate() {
        s.apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({
                "component":component,
                "library":definition.library,
                "definition":definition.id,
                "definition_revision":definition.revision,
                "mapping":{"1":"1","2":"2"},
                "expected_revision":s.revision()
            }),
        )
        .unwrap();
        s.apply(
            crate::PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component":component,"x_nm":width_nm - 8 * MM,"y_nm":(height_nm - 8 * MM) + idx as i64 * 4 * MM,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    let fp = view(&s).footprints().next().unwrap().id;
    let pad_name = format!("{fp}:1");
    let target = view(&s).net_class_target_for_copper(&pad_name).unwrap().unwrap();
    (s, json!(target))
}

/// A four-layer board with a closed 40 mm × 40 mm outline and one net target for zones.
fn board_with_net() -> (Session, serde_json::Value) {
    board_with_net_sized(40 * MM, 40 * MM)
}

/// Add a copper zone polygon on `layer` and pour zones.
fn add_zone(s: &mut Session, layer: Uuid, target: &serde_json::Value, pts: &[[i64; 2]], holes: &[Vec<[i64; 2]>], options: Options) -> String {
    let before: std::collections::BTreeSet<_> = view(s).zones().iter().map(|z| z.id).collect();
    let points: Vec<_> = pts.iter().map(|&[x_nm, y_nm]| Point { x_nm, y_nm }).collect();
    let hole_pts: Vec<Vec<_>> = holes.iter().map(|h| h.iter().map(|&[x_nm, y_nm]| Point { x_nm, y_nm }).collect()).collect();
    let mut params = json!({
        "layer":layer,
        "target":target,
        "points":points,
        "options":options,
        "expected_revision":s.revision()
    });
    if !hole_pts.is_empty() {
        params["holes"] = json!(hole_pts);
    }
    s.apply(ADD_ZONE, &params).unwrap();
    let zone_id = view(s).zones().iter().find(|z| !before.contains(&z.id)).unwrap().id.to_string();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    zone_id
}

fn check(s: &Session, overrides: serde_json::Value) -> serde_json::Value {
    s.check_design(&overrides).unwrap()
}

fn findings<'a>(report: &'a serde_json::Value, kind: &str) -> Vec<&'a serde_json::Value> {
    report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == kind).collect()
}

fn set_rules(s: &mut Session, rules: serde_json::Value, features: Option<serde_json::Value>) -> Result<u64, CommandError> {
    let board = s.project().unwrap().board_target().unwrap().board;
    let mut params = json!({"board":board,"expected_revision":s.revision(),"rules":rules});
    if let Some(features) = features {
        params["copper_features"] = features;
    }
    s.apply(SET_RULES, &params)
}

fn inner_layer(s: &Session) -> (Uuid, String) {
    let layer = view(s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side.is_none()).unwrap();
    (layer.id, layer.name)
}

/// A pour neck of 0.08 mm joining two wide copper lobes triggers one `connection_width` finding
/// at the narrowest throat with a 0.10 mm rule, and passes at equality (0.08 mm).
#[test]
fn pour_neck_flags_connection_width_and_accepts_equality() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    // Dumbbell: left lobe [5..9, 5..9] mm, neck [9..11, 6.96..7.04] mm (width 0.08 mm), right lobe [11..15, 5..9] mm.
    let dumbbell = [
        [5 * MM, 5 * MM],
        [9 * MM, 5 * MM],
        [9 * MM, 6_960_000],
        [11 * MM, 6_960_000],
        [11 * MM, 5 * MM],
        [15 * MM, 5 * MM],
        [15 * MM, 9 * MM],
        [11 * MM, 9 * MM],
        [11 * MM, 7_040_000],
        [9 * MM, 7_040_000],
        [9 * MM, 9 * MM],
        [5 * MM, 9 * MM],
    ];
    let zone_id = add_zone(
        &mut s,
        top,
        &target,
        &dumbbell,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );

    let report = check(&s, json!({"min_connection_width_nm":100_000}));
    let found = findings(&report, "connection_width");
    assert_eq!(found.len(), 1, "{report:#}");
    assert_eq!(found[0]["items"], json!([zone_id]));
    assert_eq!(found[0]["message"], "Copper connection width 0.080 mm on Top is below the 0.100 mm rule");
    let at_x = found[0]["at"]["x_nm"].as_i64().unwrap();
    let at_y = found[0]["at"]["y_nm"].as_i64().unwrap();
    assert!((9 * MM..=11 * MM).contains(&at_x), "marker x={at_x} should lie in neck [9..11] mm");
    assert!((at_y - 7 * MM).abs() <= 2_000, "marker y={at_y} should lie at neck center 7.000 mm");
    assert_eq!(report["copper_features"], json!({"min_connection_width_nm":100_000}));
    assert_eq!(report["sources"]["min_connection_width_nm"]["kind"], "request");
    // A neck bridging two wide lobes must not double-report as a copper sliver.
    let both = check(&s, json!({"min_connection_width_nm":100_000,"min_copper_sliver_nm":100_000}));
    assert_eq!(findings(&both, "connection_width").len(), 1, "{both:#}");
    assert!(findings(&both, "copper_sliver").is_empty(), "{both:#}");
    // Equality passes.
    assert!(findings(&check(&s, json!({"min_connection_width_nm":80_000})), "connection_width").is_empty());
}

/// A short 0.020 mm × 0.100 mm parallel-sided neck between wide shoulders is bridged by
/// morphological regrowth under a 0.150 mm opening, yet must still report one 0.100 mm
/// `connection_width` finding at its center (none at 0.100 mm equality), matching a
/// long-bridge control without duplicating it and keeping a separated short stub quiet.
#[test]
fn short_parallel_neck_between_wide_shoulders_flags_connection_width() {
    let solid = || Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() };
    for (bridge_len, expected_x) in [(20_000_i64, 6_010_000_i64), (MM, 6_500_000_i64)] {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let dumbbell = [
            [5 * MM, 5 * MM],
            [6 * MM, 5 * MM],
            [6 * MM, 5_200_000],
            [6 * MM + bridge_len, 5_200_000],
            [6 * MM + bridge_len, 5 * MM],
            [7 * MM + bridge_len, 5 * MM],
            [7 * MM + bridge_len, 5_500_000],
            [6 * MM + bridge_len, 5_500_000],
            [6 * MM + bridge_len, 5_300_000],
            [6 * MM, 5_300_000],
            [6 * MM, 5_500_000],
            [5 * MM, 5_500_000],
        ];
        let zone_id = add_zone(&mut s, top, &target, &dumbbell, &[], solid());

        for (limit, count) in [(150_000_i64, 1_usize), (100_001, 1), (100_000, 0)] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            assert_eq!(found.len(), count, "bridge_len={bridge_len}, limit={limit}: {report:#}");
            if let Some(v) = found.first() {
                assert_eq!(v["items"], json!([zone_id]), "bridge_len={bridge_len}, limit={limit}");
                assert_eq!(v["measure"], json!({"value":100_000,"limit":limit,"layer":top}), "bridge_len={bridge_len}, limit={limit}");
                let at_x = v["at"]["x_nm"].as_i64().unwrap();
                let at_y = v["at"]["y_nm"].as_i64().unwrap();
                assert!((at_x - expected_x).abs() <= 1_000, "bridge_len={bridge_len}: x={at_x} vs {expected_x}");
                assert!((at_y - 5_250_000).abs() <= 1_000, "bridge_len={bridge_len}: y={at_y} vs 5250000");
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report, "bridge_len={bridge_len}, limit={limit}");
        }
        let both = check(&s, json!({"min_connection_width_nm":150_000,"min_copper_sliver_nm":150_000}));
        assert_eq!(findings(&both, "connection_width").len(), 1, "bridge_len={bridge_len}: {both:#}");
        assert!(findings(&both, "copper_sliver").is_empty(), "bridge_len={bridge_len}: {both:#}");
    }

    // Short 0.020 mm × 0.100 mm stub on the same island facing a legal shoulder across a
    // 0.010 mm air gap must stay quiet (no air-gap jump into the opposite lobe).
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    let stub_across_gap = [
        [5 * MM, 5 * MM],
        [6 * MM, 5 * MM],
        [6 * MM, 5_200_000],
        [6_020_000, 5_200_000],
        [6_020_000, 5_300_000],
        [6 * MM, 5_300_000],
        [6 * MM, 5_500_000],
        [6_030_000, 5_500_000],
        [6_030_000, 5 * MM],
        [7_030_000, 5 * MM],
        [7_030_000, 5_800_000],
        [5 * MM, 5_800_000],
    ];
    add_zone(&mut s, top, &target, &stub_across_gap, &[], solid());
    let params = json!({"min_connection_width_nm":150_000});
    let report = check(&s, params.clone());
    assert!(findings(&report, "connection_width").is_empty(), "short separated stub should not flag: {report:#}");
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
}

/// The terminal lobe fits a 75 µm disk near (101, 30) µm, but neither transverse
/// probe plane (x = 76 or 126 µm) admits it. There is no wider lobe beyond it.
#[test]
fn short_neck_to_off_axis_terminal_shoulder() {
    let local = [(-1000, -50), (201, -50), (201, 50), (101, 170), (1, 50), (0, 50), (0, 450), (-1000, 450)];
    for (sx, sy) in [(1_i64, 1_i64), (-1, 1), (1, -1), (-1, -1)] {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let mut outline = local.map(|(x, y)| [6 * MM + sx * x * 1000, 5_250_000 + sy * y * 1000]);
        if sx != sy {
            outline.reverse();
        }
        let zone = add_zone(
            &mut s,
            top,
            &target,
            &outline,
            &[],
            Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
        );
        for (limit, count) in [(150_000, 1), (100_000, 0)] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            assert_eq!(found.len(), count, "sx={sx} sy={sy} limit={limit}: {report:#}");
            if let Some(v) = found.first() {
                assert_eq!(v["items"], json!([zone]));
                assert_eq!(v["measure"], json!({"value":100_000,"limit":limit,"layer":top}));
                assert_eq!(v["at"], json!({"x_nm":6 * MM + sx * 500,"y_nm":5_250_000}));
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
        }
    }
}

/// A single short stepped sub-limit bridge (e.g. 0.100 mm stepping outward to 0.101 mm with no
/// intervening legal shoulder) must coalesce to one `connection_width` finding at its narrowest
/// local throat regardless of step direction, asymmetry, or multiple sub-limit steps, stay quiet
/// at exact equality, and preserve separate findings when legal copper separates two short necks.
#[test]
fn short_stepped_neck_coalesces_to_narrowest_throat() {
    let solid = || Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() };
    let origin = [6 * MM, 5_250_000];
    let stepped_zone = |spans: &[(i64, i64, i64, i64)]| {
        let mut pts: Vec<[i64; 2]> = Vec::new();
        let push = |pts: &mut Vec<[i64; 2]>, p: [i64; 2]| {
            if pts.last() == Some(&p) {
                return;
            }
            if let [.., a, b] = pts.as_slice()
                && ((a[0] == b[0] && b[0] == p[0]) || (a[1] == b[1] && b[1] == p[1]))
            {
                pts.pop();
            }
            pts.push(p);
        };
        for &(x0, x1, yb, _) in spans {
            push(&mut pts, [origin[0] + x0, origin[1] + yb]);
            push(&mut pts, [origin[0] + x1, origin[1] + yb]);
        }
        for &(x0, x1, _, yt) in spans.iter().rev() {
            push(&mut pts, [origin[0] + x1, origin[1] + yt]);
            push(&mut pts, [origin[0] + x0, origin[1] + yt]);
        }
        pts
    };

    let single_throat_cases = [
        (
            "step_out_100_to_101",
            vec![
                (-MM, 0, -250_000, 250_000),
                (0, 10_000, -50_000, 50_000),
                (10_000, 28_000, -50_500, 50_500),
                (28_000, MM + 28_000, -250_000, 250_000),
            ],
            [6_005_000_i64, 5_250_000_i64],
        ),
        (
            "mirrored_101_to_100",
            vec![
                (-MM, 0, -250_000, 250_000),
                (0, 18_000, -50_500, 50_500),
                (18_000, 28_000, -50_000, 50_000),
                (28_000, MM + 28_000, -250_000, 250_000),
            ],
            [6_023_000, 5_250_000],
        ),
        (
            "one_sided_step_100_to_101",
            vec![
                (-MM, 0, -250_000, 250_000),
                (0, 10_000, -50_000, 50_000),
                (10_000, 28_000, -50_000, 51_000),
                (28_000, MM + 28_000, -250_000, 250_000),
            ],
            [6_005_000, 5_250_000],
        ),
        (
            "three_step_102_100_101",
            vec![
                (-MM, 0, -250_000, 250_000),
                (0, 8_000, -51_000, 51_000),
                (8_000, 18_000, -50_000, 50_000),
                (18_000, 28_000, -50_500, 50_500),
                (28_000, MM + 28_000, -250_000, 250_000),
            ],
            [6_013_000, 5_250_000],
        ),
    ];

    for (label, spans, expected_at) in single_throat_cases {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let outline = stepped_zone(&spans);
        let zone_id = add_zone(&mut s, top, &target, &outline, &[], solid());
        for (limit, count) in [(150_000_i64, 1_usize), (100_001, 1), (100_000, 0)] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            assert_eq!(found.len(), count, "case={label}, limit={limit}: {report:#}");
            if let Some(v) = found.first() {
                assert_eq!(v["items"], json!([zone_id]), "case={label}, limit={limit}");
                assert_eq!(v["measure"], json!({"value":100_000,"limit":limit,"layer":top}), "case={label}, limit={limit}");
                assert_eq!(v["at"], json!({"x_nm":expected_at[0],"y_nm":expected_at[1]}), "case={label}, limit={limit}");
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report, "case={label}, limit={limit}");
        }
        let both = check(&s, json!({"min_connection_width_nm":150_000,"min_copper_sliver_nm":150_000}));
        assert_eq!(findings(&both, "connection_width").len(), 1, "case={label}: {both:#}");
        assert!(findings(&both, "copper_sliver").is_empty(), "case={label}: {both:#}");
    }

    // Two distinct short necks separated by an intervening legal shoulder (symmetric 0.150 mm
    // middle lobe, flush-bottom 0.300 mm middle lobe, and flush-bottom triangular middle lobe
    // with no parallel middle walls) must retain both findings.
    let triangular_middle: Vec<[i64; 2]> = [
        [-MM, -50_000],
        [MM + 228_000, -50_000],
        [MM + 228_000, 450_000],
        [228_000, 450_000],
        [228_000, 51_000],
        [210_000, 51_000],
        [110_000, 250_000],
        [10_000, 50_000],
        [0, 50_000],
        [0, 450_000],
        [-MM, 450_000],
    ]
    .into_iter()
    .map(|[dx, dy]| [origin[0] + dx, origin[1] + dy])
    .collect();
    let off_probe_triangular_local: [[i64; 2]; 11] = [
        [-MM, -50_000],
        [2_202_000, -50_000],
        [2_202_000, 450_000],
        [202_000, 450_000],
        [202_000, 50_000],
        [201_000, 50_000],
        [101_000, 170_000],
        [1_000, 50_000],
        [0, 50_000],
        [0, 450_000],
        [-MM, 450_000],
    ];
    let off_probe_triangular: Vec<[i64; 2]> = off_probe_triangular_local.iter().map(|&[dx, dy]| [origin[0] + dx, origin[1] + dy]).collect();
    let off_probe_triangular_mirror_x: Vec<[i64; 2]> =
        off_probe_triangular_local.iter().rev().map(|&[dx, dy]| [origin[0] + (202_000 - dx), origin[1] + dy]).collect();
    let off_probe_triangular_mirror_y: Vec<[i64; 2]> =
        off_probe_triangular_local.iter().rev().map(|&[dx, dy]| [origin[0] + dx, origin[1] - dy]).collect();
    let distinct_neck_cases = [
        (
            "symmetric_legal_middle",
            stepped_zone(&[
                (-MM, 0, -250_000, 250_000),
                (0, 10_000, -50_000, 50_000),
                (10_000, 210_000, -75_000, 75_000),
                (210_000, 228_000, -50_500, 50_500),
                (228_000, MM + 228_000, -250_000, 250_000),
            ]),
            [(6_005_000_i64, 5_250_000_i64, 100_000_i64), (6_219_000, 5_250_000, 101_000)],
        ),
        (
            "flush_bottom_legal_middle",
            stepped_zone(&[
                (-MM, 0, -50_000, 450_000),
                (0, 10_000, -50_000, 50_000),
                (10_000, 210_000, -50_000, 250_000),
                (210_000, 228_000, -50_000, 51_000),
                (228_000, MM + 228_000, -50_000, 450_000),
            ]),
            [(6_005_000, 5_250_000, 100_000), (6_219_000, 5_250_500, 101_000)],
        ),
        ("flush_bottom_triangular_middle", triangular_middle, [(6_005_000, 5_250_000, 100_000), (6_219_000, 5_250_500, 101_000)]),
        ("off_probe_triangular_middle", off_probe_triangular, [(6_000_500, 5_250_000, 100_000), (6_201_500, 5_250_000, 100_000)]),
        ("off_probe_triangular_middle_mirror_x", off_probe_triangular_mirror_x, [(6_000_500, 5_250_000, 100_000), (6_201_500, 5_250_000, 100_000)]),
        ("off_probe_triangular_middle_mirror_y", off_probe_triangular_mirror_y, [(6_000_500, 5_250_000, 100_000), (6_201_500, 5_250_000, 100_000)]),
    ];

    for (label, outline, expected) in distinct_neck_cases {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let zone_id = add_zone(&mut s, top, &target, &outline, &[], solid());
        for (limit, expect_findings) in [(150_000_i64, true), (100_000, false)] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            if expect_findings {
                assert_eq!(found.len(), 2, "case={label}, limit={limit}: {report:#}");
                for (ex, ey, ew) in expected {
                    assert!(
                        found.iter().any(|v| {
                            v["items"] == json!([zone_id])
                                && v["at"] == json!({"x_nm":ex,"y_nm":ey})
                                && v["measure"] == json!({"value":ew,"limit":limit,"layer":top})
                        }),
                        "case={label}, limit={limit}: missing ({ex},{ey}) width={ew} in {found:?}"
                    );
                }
            } else {
                assert!(found.is_empty(), "case={label}, limit={limit}: {report:#}");
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report, "case={label}, limit={limit}");
        }
        let both = check(&s, json!({"min_connection_width_nm":150_000,"min_copper_sliver_nm":150_000}));
        assert_eq!(findings(&both, "connection_width").len(), 2, "case={label}: {both:#}");
        assert!(findings(&both, "copper_sliver").is_empty(), "case={label}: {both:#}");
    }
}

/// A 0.100 mm neck from a triangular notch tip to the interior of an opposing flat edge is
/// bridged by morphological regrowth under a 0.150 mm opening, yet must report exactly one
/// 0.100 mm `connection_width` finding near `(6.000, 5.050)` mm (none at 0.100 mm equality,
/// on legal-width controls, or without two legal shoulders), deduplicate against opening-split
/// notches, handle collinearly split opposing edges and cutout-corner pinches, and match
/// between `check_design` and budget-1 `CheckJob`.
#[test]
fn notch_corner_opposite_flat_edge_flags_connection_width() {
    let solid = || Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() };

    let notch = [
        [5 * MM, 5 * MM],
        [7 * MM, 5 * MM],
        [7 * MM, 5_500_000],
        [6_200_000, 5_500_000],
        [6 * MM, 5_100_000],
        [5_800_000, 5_500_000],
        [5 * MM, 5_500_000],
    ];
    let split_base = [
        [5 * MM, 5 * MM],
        [6 * MM, 5 * MM],
        [7 * MM, 5 * MM],
        [7 * MM, 5_500_000],
        [6_200_000, 5_500_000],
        [6 * MM, 5_100_000],
        [5_800_000, 5_500_000],
        [5 * MM, 5_500_000],
    ];
    let shallow_notch = [
        [5 * MM, 5 * MM],
        [7 * MM, 5 * MM],
        [7 * MM, 5_200_000],
        [6_800_000, 5_200_000],
        [6 * MM, 5_100_000],
        [5_200_000, 5_200_000],
        [5 * MM, 5_200_000],
    ];
    for (label, outline) in [("steep", notch.as_slice()), ("split_base", split_base.as_slice()), ("shallow", shallow_notch.as_slice())] {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let zone_id = add_zone(&mut s, top, &target, outline, &[], solid());
        for (limit, count) in [(150_000_i64, 1_usize), (100_001, 1), (100_000, 0)] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            assert_eq!(found.len(), count, "case={label}, limit={limit}: {report:#}");
            if let Some(v) = found.first() {
                assert_eq!(v["items"], json!([zone_id]), "case={label}, limit={limit}");
                assert_eq!(v["measure"], json!({"value":100_000,"limit":limit,"layer":top}), "case={label}, limit={limit}");
                let at_x = v["at"]["x_nm"].as_i64().unwrap();
                let at_y = v["at"]["y_nm"].as_i64().unwrap();
                assert!((at_x - 6 * MM).abs() <= 1_000, "case={label}: x={at_x} vs 6000000");
                assert!((at_y - 5_050_000).abs() <= 1_000, "case={label}: y={at_y} vs 5050000");
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report, "case={label}, limit={limit}");
        }
        let both = check(&s, json!({"min_connection_width_nm":150_000,"min_copper_sliver_nm":150_000}));
        assert_eq!(findings(&both, "connection_width").len(), 1, "case={label}: {both:#}");
        assert!(findings(&both, "copper_sliver").is_empty(), "case={label}: {both:#}");
    }

    // Legal-width notch controls (0.150 mm equality and 0.200 mm wide) stay quiet under 0.150 mm.
    for tip_y in [5_150_000_i64, 5_200_000] {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let legal = [
            [5 * MM, 5 * MM],
            [7 * MM, 5 * MM],
            [7 * MM, 5_500_000],
            [6_200_000, 5_500_000],
            [6 * MM, tip_y],
            [5_800_000, 5_500_000],
            [5 * MM, 5_500_000],
        ];
        add_zone(&mut s, top, &target, &legal, &[], solid());
        let params = json!({"min_connection_width_nm":150_000});
        let report = check(&s, params.clone());
        assert!(findings(&report, "connection_width").is_empty(), "tip_y={tip_y}: {report:#}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }

    // Free-end notch with no legal shoulder on the right side stays quiet.
    {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let free_end = [
            [5 * MM, 5 * MM],
            [6_050_000, 5 * MM],
            [6_050_000, 5_500_000],
            [6_030_000, 5_500_000],
            [6 * MM, 5_100_000],
            [5_800_000, 5_500_000],
            [5 * MM, 5_500_000],
        ];
        add_zone(&mut s, top, &target, &free_end, &[], solid());
        let params = json!({"min_connection_width_nm":150_000});
        let report = check(&s, params.clone());
        assert!(findings(&report, "connection_width").is_empty(), "free-end notch should stay quiet: {report:#}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }

    // Triangular cutout corner pinching 0.100 mm from the outer bottom edge flags once even with a
    // wide copper return path above the cutout.
    {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let outer = [[5 * MM, 5 * MM], [7 * MM, 5 * MM], [7 * MM, 6 * MM], [5 * MM, 6 * MM]];
        let hole = vec![[5_800_000, 5_500_000], [6_200_000, 5_500_000], [6 * MM, 5_100_000]];
        let zone_id = add_zone(&mut s, top, &target, &outer, &[hole], solid());
        for (limit, count) in [(150_000_i64, 1_usize), (100_000, 0)] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            assert_eq!(found.len(), count, "hole_pinch limit={limit}: {report:#}");
            if let Some(v) = found.first() {
                assert_eq!(v["items"], json!([zone_id]));
                assert_eq!(v["measure"], json!({"value":100_000,"limit":limit,"layer":top}));
                let at_x = v["at"]["x_nm"].as_i64().unwrap();
                let at_y = v["at"]["y_nm"].as_i64().unwrap();
                assert!((at_x - 6 * MM).abs() <= 1_000, "hole_pinch x={at_x}");
                assert!((at_y - 5_050_000).abs() <= 1_000, "hole_pinch y={at_y}");
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
        }
    }
}

/// A 0.100 mm neck where a receding notch tip projects onto the reflex endpoint of an opposite
/// stepped flat wall (left-stepped, mirrored right-stepped, staggered step-to-step, or
/// cutout-to-stepped-outer) is bridged by morphological regrowth under a 0.150 mm opening, yet
/// must report exactly one 0.100 mm `connection_width` finding at `(6.000, 5.050)` mm (none at
/// 0.100 mm equality, legal width, or without two legal shoulders) in both `check_design` and
/// budget-1 `CheckJob`.
#[test]
fn notch_opposite_stepped_edge_endpoint_flags_connection_width() {
    let solid = || Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() };

    let left_step = [
        [5 * MM, 4_800_000],
        [6 * MM, 4_800_000],
        [6 * MM, 5 * MM],
        [7 * MM, 5 * MM],
        [7 * MM, 5_500_000],
        [6_200_000, 5_500_000],
        [6 * MM, 5_100_000],
        [5_800_000, 5_500_000],
        [5 * MM, 5_500_000],
    ];
    let right_step = [
        [5 * MM, 5 * MM],
        [6 * MM, 5 * MM],
        [6 * MM, 4_800_000],
        [7 * MM, 4_800_000],
        [7 * MM, 5_500_000],
        [6_200_000, 5_500_000],
        [6 * MM, 5_100_000],
        [5_800_000, 5_500_000],
        [5 * MM, 5_500_000],
    ];
    let staggered_step = [
        [5 * MM, 4_800_000],
        [6 * MM, 4_800_000],
        [6 * MM, 5 * MM],
        [7 * MM, 5 * MM],
        [7 * MM, 5_500_000],
        [6 * MM, 5_500_000],
        [6 * MM, 5_100_000],
        [5 * MM, 5_100_000],
    ];
    for (label, outline) in
        [("left_step", left_step.as_slice()), ("right_step", right_step.as_slice()), ("staggered_step", staggered_step.as_slice())]
    {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let zone_id = add_zone(&mut s, top, &target, outline, &[], solid());
        for (limit, count) in [(150_000_i64, 1_usize), (140_000, 1), (100_001, 1), (100_000, 0)] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            assert_eq!(found.len(), count, "case={label}, limit={limit}: {report:#}");
            if let Some(v) = found.first() {
                assert_eq!(v["items"], json!([zone_id]), "case={label}, limit={limit}");
                assert_eq!(v["measure"], json!({"value":100_000,"limit":limit,"layer":top}), "case={label}, limit={limit}");
                assert_eq!(v["at"], json!({"x_nm":6 * MM,"y_nm":5_050_000}), "case={label}, limit={limit}");
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report, "case={label}, limit={limit}");
        }
        let both = check(&s, json!({"min_connection_width_nm":150_000,"min_copper_sliver_nm":150_000}));
        assert_eq!(findings(&both, "connection_width").len(), 1, "case={label}: {both:#}");
        assert!(findings(&both, "copper_sliver").is_empty(), "case={label}: {both:#}");
    }

    // Legal-width stepped-base controls (0.150 mm equality and 0.200 mm wide) stay quiet under 0.150 mm.
    for tip_y in [5_150_000_i64, 5_200_000] {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let legal = [
            [5 * MM, 4_800_000],
            [6 * MM, 4_800_000],
            [6 * MM, 5 * MM],
            [7 * MM, 5 * MM],
            [7 * MM, 5_500_000],
            [6_200_000, 5_500_000],
            [6 * MM, tip_y],
            [5_800_000, 5_500_000],
            [5 * MM, 5_500_000],
        ];
        add_zone(&mut s, top, &target, &legal, &[], solid());
        let params = json!({"min_connection_width_nm":150_000});
        let report = check(&s, params.clone());
        assert!(findings(&report, "connection_width").is_empty(), "tip_y={tip_y}: {report:#}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }

    // Free-end stepped notch with no legal shoulder on the right stays quiet.
    {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let free_end = [
            [5 * MM, 4_800_000],
            [6 * MM, 4_800_000],
            [6 * MM, 5 * MM],
            [6_050_000, 5 * MM],
            [6_050_000, 5_500_000],
            [6_030_000, 5_500_000],
            [6 * MM, 5_100_000],
            [5_800_000, 5_500_000],
            [5 * MM, 5_500_000],
        ];
        add_zone(&mut s, top, &target, &free_end, &[], solid());
        let params = json!({"min_connection_width_nm":150_000});
        let report = check(&s, params.clone());
        assert!(findings(&report, "connection_width").is_empty(), "free-end stepped notch should stay quiet: {report:#}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }

    // Cutout corner aligned with a stepped outer endpoint flags once even with a wide return path.
    {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let outer = [[5 * MM, 4_800_000], [6 * MM, 4_800_000], [6 * MM, 5 * MM], [7 * MM, 5 * MM], [7 * MM, 6 * MM], [5 * MM, 6 * MM]];
        let hole = vec![[5_800_000, 5_500_000], [6_200_000, 5_500_000], [6 * MM, 5_100_000]];
        let zone_id = add_zone(&mut s, top, &target, &outer, &[hole], solid());
        for (limit, count) in [(150_000_i64, 1_usize), (100_000, 0)] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            assert_eq!(found.len(), count, "hole_step limit={limit}: {report:#}");
            if let Some(v) = found.first() {
                assert_eq!(v["items"], json!([zone_id]));
                assert_eq!(v["measure"], json!({"value":100_000,"limit":limit,"layer":top}));
                assert_eq!(v["at"], json!({"x_nm":6 * MM,"y_nm":5_050_000}));
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
        }
    }
}

#[test]
fn limit_width_shoulders_still_anchor_a_narrow_connection() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    let dumbbell = [
        [5 * MM, 5 * MM],
        [6 * MM, 5 * MM],
        [6 * MM, 5_025_000],
        [7 * MM, 5_025_000],
        [7 * MM, 5 * MM],
        [8 * MM, 5 * MM],
        [8 * MM, 5_150_000],
        [7 * MM, 5_150_000],
        [7 * MM, 5_125_000],
        [6 * MM, 5_125_000],
        [6 * MM, 5_150_000],
        [5 * MM, 5_150_000],
    ];
    let solid = || Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() };
    let zone_id = add_zone(&mut s, top, &target, &dumbbell, &[], solid());
    let uniform = [[5 * MM, 7 * MM], [8 * MM, 7 * MM], [8 * MM, 7_150_000], [5 * MM, 7_150_000]];
    add_zone(&mut s, top, &target, &uniform, &[], solid());
    for (limit, count) in [(150_000, 1), (100_000, 0), (100_001, 1)] {
        let params = json!({"min_connection_width_nm":limit});
        let report = check(&s, params.clone());
        let found = findings(&report, "connection_width");
        assert_eq!(found.len(), count, "limit={limit}, found={found:?}");
        if let Some(v) = found.first() {
            assert_eq!(v["items"], json!([zone_id]));
            assert_eq!(v["at"], json!({"x_nm":6_500_000,"y_nm":5_075_000}), "limit={limit}, v={v}");
            if limit == 100_001 {
                assert_eq!(v["message"], "Copper connection width 0.100000 mm on Top is below the 0.100001 mm rule");
            }
        }
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// The same 100 µm bridge between 140 µm lobes must survive tightening the rule past
/// both lobes, whether the finished copper comes from one pour or three track strokes.
#[test]
fn narrow_bridge_survives_loss_of_pour_and_track_shoulders() {
    for poured in [true, false] {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let zone = if poured {
            let outline = [
                [5 * MM, 5_005_000],
                [6 * MM, 5_005_000],
                [6 * MM, 5_025_000],
                [7 * MM, 5_025_000],
                [7 * MM, 5_005_000],
                [8 * MM, 5_005_000],
                [8 * MM, 5_145_000],
                [7 * MM, 5_145_000],
                [7 * MM, 5_125_000],
                [6 * MM, 5_125_000],
                [6 * MM, 5_145_000],
                [5 * MM, 5_145_000],
            ];
            let options = Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() };
            Some(add_zone(&mut s, top, &target, &outline, &[], options))
        } else {
            for (x, width) in [(5, 140_000), (6, 100_000), (7, 140_000)] {
                let points = [x, x + 1].map(|mm| Point { x_nm: mm * MM, y_nm: 5_075_000 });
                s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":width,"points":points,"expected_revision":s.revision()})).unwrap();
            }
            None
        };
        let board = s.project().unwrap().board_target().unwrap().board;
        let revision = s.revision();
        for limit in [130_000, 150_000, 100_000] {
            let params = json!({"board":board,"min_connection_width_nm":limit});
            let response = s.execute(CHECK_DESIGN, &params).unwrap();
            let report = &response["design_check"];
            let necks = findings(report, "connection_width");
            assert_eq!(necks.len(), usize::from(limit > 100_000), "poured={poured}, limit={limit}: {report:#}");
            if let Some(neck) = necks.first() {
                assert_eq!(neck["at"], json!({"x_nm":6_500_000,"y_nm":5_075_000}));
                assert_eq!(neck["measure"], json!({"value":100_000,"limit":limit,"layer":top}));
                if let Some(id) = &zone {
                    assert_eq!(neck["items"], json!([id]));
                }
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(&serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
            assert_eq!(s.revision(), revision);
        }
    }
}

#[test]
fn offset_neck_uses_the_only_fitting_center_on_each_shoulder() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    let outline = [
        [5 * MM, 5 * MM],
        [6 * MM, 5 * MM],
        [6 * MM, 5_000_250],
        [7 * MM, 5_000_250],
        [7 * MM, 5 * MM],
        [8 * MM, 5 * MM],
        [8 * MM, 5_150_000],
        [7 * MM, 5_150_000],
        [7 * MM, 5_149_250],
        [6 * MM, 5_149_250],
        [6 * MM, 5_150_000],
        [5 * MM, 5_150_000],
    ];
    let id = add_zone(
        &mut s,
        top,
        &target,
        &outline,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );
    for (limit, count) in [(150_000, 1), (149_000, 0)] {
        let params = json!({"min_connection_width_nm":limit});
        let report = check(&s, params.clone());
        let found = findings(&report, "connection_width");
        assert_eq!(found.len(), count, "{report:#}");
        if let Some(v) = found.first() {
            assert_eq!(v["items"], json!([id]));
            assert_eq!(v["at"], json!({"x_nm":6_500_000,"y_nm":5_074_750}));
            assert_eq!(v["message"], "Copper connection width 0.149 mm on Top is below the 0.150 mm rule");
        }
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

#[test]
fn mixed_and_near_limit_necks_keep_independent_markers() {
    for widths in [vec![400_000, 100_000, 400_000, 100_000, 150_000], vec![150_000, 149_000, 150_000], vec![150_000, 149_999, 150_000]] {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let mut outline = Vec::new();
        for (i, &width) in widths.iter().enumerate() {
            let x = (5 + i as i64) * MM;
            let y = 5_075_000 - width / 2;
            outline.extend([[x, y], [x + MM, y]]);
        }
        for (i, &width) in widths.iter().enumerate().rev() {
            let x = (5 + i as i64) * MM;
            let y = 5_075_000 - width / 2 + width;
            if outline.last().unwrap()[1] == y {
                outline.pop();
            } else {
                outline.push([x + MM, y]);
            }
            outline.push([x, y]);
        }
        let id = add_zone(
            &mut s,
            top,
            &target,
            &outline,
            &[],
            Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
        );
        let params = json!({"min_connection_width_nm":150_000});
        let report = check(&s, params.clone());
        let found = findings(&report, "connection_width");
        assert_eq!(found.len(), widths.len() / 2, "{widths:?}: {report:#}");
        for i in (1..widths.len()).step_by(2) {
            let x = (5 + i as i64) * MM + MM / 2;
            assert!(
                found.iter().any(|v| v["items"] == json!([id]) && v["at"]["x_nm"] == x && (v["at"]["y_nm"].as_i64().unwrap() - 5_075_000).abs() <= 1),
                "{found:?}"
            );
        }
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// A pad-to-pour thermal relief with 0.10 mm spokes fails a 0.15 mm minimum connection width
/// rule and passes at 0.10 mm.
#[test]
fn pad_to_pour_thermal_neck_flags_connection_width() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    // Surround the resistor at (32, 32) mm with a thermal-relief zone whose spoke width is 0.10 mm.
    let box_pts = [[26 * MM, 26 * MM], [38 * MM, 26 * MM], [38 * MM, 38 * MM], [26 * MM, 38 * MM]];
    add_zone(
        &mut s,
        top,
        &target,
        &box_pts,
        &[],
        Options {
            connection: Connection::Thermal,
            thermal_gap_nm: 300_000,
            spoke_width_nm: 100_000,
            min_island_area_nm2: 0,
            min_width_nm: 0,
            ..Options::default()
        },
    );

    let report = check(&s, json!({"min_connection_width_nm":150_000}));
    let found = findings(&report, "connection_width");
    assert!(!found.is_empty(), "expected thermal spoke neck findings: {report:#}");
    for violation in &found {
        assert!(violation["message"].as_str().unwrap().contains("0.100 mm"), "{violation:#}");
        assert!(violation["message"].as_str().unwrap().contains("0.150 mm"), "{violation:#}");
    }
    assert!(findings(&check(&s, json!({"min_connection_width_nm":100_000})), "connection_width").is_empty());
}

/// A solid pour that meets a pad through a 0.10 mm neck (or a 0.10 mm track joining two pads)
/// fails a 0.15 mm minimum connection width rule and passes at 0.10 mm.
#[test]
fn narrow_track_bridge_between_pads_flags_connection_width() {
    let (mut s, _target) = board_with_net();
    let top = copper_layers(&s)[0];
    // Connect the two resistor pad-1 lands (at y = 32 mm and y = 36 mm) with a 0.10 mm track.
    let pads: Vec<_> = view(&s)
        .footprints()
        .flat_map(|fp| {
            let id = fp.id.clone();
            fp.pads.into_iter().filter(|pad| pad.number == "1").map(move |pad| (id.clone(), pad.center))
        })
        .collect();
    assert_eq!(pads.len(), 2);
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer":top,
            "width_nm":100_000,
            "points":[{"x_nm":pads[0].1.x_nm,"y_nm":pads[0].1.y_nm},{"x_nm":pads[1].1.x_nm,"y_nm":pads[1].1.y_nm}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let report = check(&s, json!({"min_connection_width_nm":150_000}));
    let found = findings(&report, "connection_width");
    assert_eq!(found.len(), 1, "{report:#}");
    assert_eq!(found[0]["message"], "Copper connection width 0.100 mm on Top is below the 0.150 mm rule");
    assert!(findings(&check(&s, json!({"min_connection_width_nm":100_000})), "connection_width").is_empty());
}

/// Put the two same-net first lands at exact coordinates, away from the other pads.
fn contact_board(shape: crate::board::definition::PadShape, width: i64, height: i64, centers: [[i64; 2]; 2]) -> Session {
    use std::sync::Arc;
    let (mut s, _) = board_with_net();
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints()[0].key().unwrap();
    let def = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    let pad = &mut def.pads[0];
    pad.center = Point { x_nm: 0, y_nm: 0 };
    pad.shape = shape;
    pad.corner_radius_nm = 0;
    pad.width_nm = width;
    pad.height_nm = height;
    def.pads[1].center = Point { x_nm: -3 * MM, y_nm: 0 };
    for (fp, [x, y]) in board.footprints_mut().iter_mut().zip(centers) {
        fp.x_nm = x;
        fp.y_nm = y;
    }
    s.open_snapshot(Arc::new(project));
    s
}

/// Tightening the minimum past the width of both lands must not hide the narrower bridge.
/// Equal-width copper and a free stub facing the second pad are not connections with necks.
#[test]
fn narrow_bridge_survives_loss_of_both_terminal_lands() {
    use crate::board::definition::PadShape;
    for (pad_width, end_y, bridge) in [(140_000, 7 * MM, true), (100_000, 7 * MM, false), (140_000, 6 * MM, false)] {
        let mut s = contact_board(PadShape::Rectangle, pad_width, MM, [[6 * MM, 5 * MM], [6 * MM, 7 * MM]]);
        let top = copper_layers(&s)[0];
        let points = [Point { x_nm: 6 * MM, y_nm: 5 * MM }, Point { x_nm: 6 * MM, y_nm: end_y }];
        s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":100_000,"points":points,"expected_revision":s.revision()})).unwrap();
        let board = s.project().unwrap().board_target().unwrap().board;
        let revision = s.revision();
        for limit in [130_000, 150_000, 100_000] {
            let params = json!({"board":board,"min_connection_width_nm":limit});
            let response = s.execute(CHECK_DESIGN, &params).unwrap();
            let report = &response["design_check"];
            let necks = findings(report, "connection_width");
            assert_eq!(necks.len(), usize::from(bridge && limit > 100_000), "pad={pad_width}, end={end_y}, limit={limit}: {report:#}");
            if let Some(neck) = necks.first() {
                assert_eq!(neck["at"], json!({"x_nm":6 * MM,"y_nm":6 * MM}));
                assert_eq!(neck["measure"], json!({"value":100_000,"limit":limit,"layer":top}));
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(&serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
            assert_eq!(s.revision(), revision);
        }
    }
}

/// The two lands are both west of the turn. No straight line through copper from
/// the middle of the arc can see them, and neither survives the 150 µm opening.
#[test]
fn bent_bridge_survives_loss_of_both_terminal_lands() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};
    use crate::board::definition::PadShape;

    for (land, return_x, bridge) in [(140_000, 9 * MM, true), (140_000, 8 * MM, false), (100_000, 9 * MM, false)] {
        let mut s = contact_board(PadShape::Rectangle, MM, land, [[6 * MM, 5 * MM], [6 * MM, 7 * MM]]);
        let top = copper_layers(&s)[0];
        let board = view(&s).target.board;
        for (y_nm, end) in [(5 * MM, 9 * MM), (7 * MM, return_x)] {
            let points = [6 * MM, end].map(|x_nm| Point { x_nm, y_nm });
            s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":100_000,"points":points,"expected_revision":s.revision()})).unwrap();
        }
        let arc = ArcTrack {
            id: Uuid::from_u128(0xa11c_0001),
            layer: top,
            width_nm: 100_000,
            center: Point { x_nm: 9 * MM, y_nm: 6 * MM },
            start: Point { x_nm: 9 * MM, y_nm: 5 * MM },
            end: Point { x_nm: 9 * MM, y_nm: 7 * MM },
            direction: Direction::Clockwise,
        };
        s.apply(SET_ARCS, &json!({"board":board,"expected_revision":s.revision(),"arcs":[arc]})).unwrap();
        let revision = s.revision();
        for limit in [130_000, 150_000, 100_000] {
            let params = json!({"board":board,"min_connection_width_nm":limit});
            let response = s.execute(CHECK_DESIGN, &params).unwrap();
            let report = &response["design_check"];
            let necks = findings(report, "connection_width");
            assert_eq!(necks.len(), usize::from(bridge && limit > 100_000), "land={land}, return={return_x}, limit={limit}: {report:#}");
            if let Some(neck) = necks.first() {
                assert_eq!(neck["measure"], json!({"value":100_000,"limit":limit,"layer":top}));
                let x = neck["at"]["x_nm"].as_i64().unwrap();
                let y = neck["at"]["y_nm"].as_i64().unwrap();
                let on_run = (6_500_000..=9 * MM).contains(&x) && (y == 5 * MM || y == 7 * MM);
                let on_arc = x >= 9 * MM && ((x - 9 * MM) as f64).hypot((y - 6 * MM) as f64).round() as i64 == MM;
                assert!(on_run || on_arc, "{neck:#}");
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(&serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
            assert_eq!(s.revision(), revision);
        }
    }
}

/// Elbows alone are not lands, even when a rule-radius disk fits at both
/// bends (including acute inside angles > 90° turns). Actual wider ends still
/// anchor one bridge across both bends, with the marker on a true narrow run
/// rather than inside a widened elbow bulge.
#[test]
fn copper_features_equal_width_elbows_do_not_anchor_necks() {
    let on_narrow_run = |route: [[i64; 2]; 4], inset: f64, at: &serde_json::Value| -> bool {
        let p = [at["x_nm"].as_i64().unwrap() as f64, at["y_nm"].as_i64().unwrap() as f64];
        (0..3).any(|k| {
            let a = [route[k][0] as f64 * MM as f64, route[k][1] as f64 * MM as f64];
            let b = [route[k + 1][0] as f64 * MM as f64, route[k + 1][1] as f64 * MM as f64];
            let d = [b[0] - a[0], b[1] - a[1]];
            let len = d[0].hypot(d[1]);
            let u = [d[0] / len, d[1] / len];
            let rel = [p[0] - a[0], p[1] - a[1]];
            let along = rel[0] * u[0] + rel[1] * u[1];
            let perp = (u[0] * rel[1] - u[1] * rel[0]).abs();
            let lo = if k == 0 { 0.0 } else { inset };
            let hi = if k == 2 { len } else { len - inset };
            perp <= 1.0 && along >= lo - 1.0 && along <= hi + 1.0
        })
    };

    for (route, ext0, ext3, inset) in [
        ([[5, 5], [7, 5], [9, 7], [11, 7]], [-1, 0], [1, 0], 20_710.0),
        ([[5, 5], [9, 5], [9, 7], [5, 7]], [-1, 0], [-1, 0], 50_000.0),
        ([[7, 3], [5, 5], [9, 5], [7, 7]], [1, -1], [-1, 1], 120_710.0),
    ] {
        for land in [None, Some(100_001), Some(140_000)] {
            let (mut s, _) = board_with_net();
            let top = copper_layers(&s)[0];
            let board = view(&s).target.board;
            let points = route.map(|[x, y]| Point { x_nm: x * MM, y_nm: y * MM });
            s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":100_000,"points":points,"expected_revision":s.revision()})).unwrap();
            if let Some(width) = land {
                for (i, [dx, dy]) in [(0, ext0), (3, ext3)] {
                    let end = points[i];
                    let extension = [end, Point { x_nm: end.x_nm + dx * MM, y_nm: end.y_nm + dy * MM }];
                    s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":width,"points":extension,"expected_revision":s.revision()})).unwrap();
                }
            }
            let revision = s.revision();
            for limit in [150_000, 140_000, 110_000, 102_000, 100_000] {
                let mut params = json!({"board":board,"min_connection_width_nm":limit});
                // The 140,000 nm terminal lands survive the 110,000 nm opening.
                // Unlike a bare elbow, the connecting bridge is not an isolated sliver.
                let check_sliver = land == Some(140_000) && limit == 110_000;
                if check_sliver {
                    params["min_copper_sliver_nm"] = json!(limit);
                }
                let response = s.execute(CHECK_DESIGN, &params).unwrap();
                let report = &response["design_check"];
                if check_sliver {
                    assert!(findings(report, "copper_sliver").is_empty(), "{route:?}: {report:#}");
                }
                let necks = findings(report, "connection_width");
                let expected = usize::from(land.is_some() && limit > 100_000);
                assert_eq!(necks.len(), expected, "route={route:?}, land={land:?}, limit={limit}: {report:#}");
                if let Some(neck) = necks.first() {
                    assert_eq!(neck["measure"], json!({"value":100_000,"limit":limit,"layer":top}));
                    assert!(
                        on_narrow_run(route, inset, &neck["at"]),
                        "marker must sit on a true narrow run, not an elbow bulge (route={route:?}, land={land:?}, limit={limit}): {neck:#}"
                    );
                    assert!(!neck["items"].as_array().unwrap().is_empty(), "{neck:#}");
                }
                let mut job = s.design_check_job(&params).unwrap();
                while !job.step(1) {}
                assert_eq!(&serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
                assert_eq!(s.revision(), revision);
            }
        }
    }

    // A single wider end on the 135° route is still a free stub, not a bridge anchored by the elbows.
    let (mut s, _) = board_with_net();
    let top = copper_layers(&s)[0];
    let board = view(&s).target.board;
    let route = [[7, 3], [5, 5], [9, 5], [7, 7]].map(|[x, y]| Point { x_nm: x * MM, y_nm: y * MM });
    s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":100_000,"points":route,"expected_revision":s.revision()})).unwrap();
    let one_land = [route[0], Point { x_nm: 8 * MM, y_nm: 2 * MM }];
    s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":140_000,"points":one_land,"expected_revision":s.revision()})).unwrap();
    for limit in [150_000, 110_000] {
        let params = json!({"board":board,"min_connection_width_nm":limit});
        let report = &s.execute(CHECK_DESIGN, &params).unwrap()["design_check"];
        assert!(findings(report, "connection_width").is_empty(), "single-ended 135° stub at limit={limit}: {report:#}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(&serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

#[test]
fn copper_features_stepped_u_bridge_reports_only_the_narrowest_run() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};

    let (mut s, _) = board_with_net();
    let top = copper_layers(&s)[0];
    let board = view(&s).target.board;
    for (y, start, end, width) in [(5, 5, 6, 100_001), (5, 6, 7, 99_000), (5, 7, 9, 100_000), (7, 9, 6, 100_000), (7, 6, 5, 100_001)] {
        let points = [start, end].map(|x| Point { x_nm: x * MM, y_nm: y * MM });
        s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":width,"points":points,"expected_revision":s.revision()})).unwrap();
    }
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa11c_0003),
        layer: top,
        width_nm: 100_000,
        center: Point { x_nm: 9 * MM, y_nm: 6 * MM },
        start: Point { x_nm: 9 * MM, y_nm: 5 * MM },
        end: Point { x_nm: 9 * MM, y_nm: 7 * MM },
        direction: Direction::Clockwise,
    };
    s.apply(SET_ARCS, &json!({"board":board,"expected_revision":s.revision(),"arcs":[arc]})).unwrap();
    let params = json!({"board":board,"min_connection_width_nm":150_000});
    let report = check(&s, params.clone());
    let necks = findings(&report, "connection_width");
    assert_eq!(necks.len(), 1, "{report:#}");
    assert_eq!(necks[0]["measure"], json!({"value":99_000,"limit":150_000,"layer":top}));
    assert_eq!(necks[0]["at"]["y_nm"], 5 * MM);
    assert!((6 * MM..7 * MM).contains(&necks[0]["at"]["x_nm"].as_i64().unwrap()));
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
}

/// No whole-nanometre erosion can separate the bridge from lands just 1 nm wider.
/// Turning the bridge back on itself must not change the straight-track result.
#[test]
fn one_nm_wider_track_shoulders_survive_a_turn() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};

    for (bent, land, return_x, bridge) in
        [(false, 100_001, 9 * MM, true), (true, 100_001, 9 * MM, true), (true, 100_001, 8 * MM, false), (true, 100_000, 9 * MM, false)]
    {
        let (mut s, _) = board_with_net();
        let top = copper_layers(&s)[0];
        let board = view(&s).target.board;
        let mut track = |y_nm, start, end, width| {
            let points = [start, end].map(|x_nm| Point { x_nm, y_nm });
            s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":width,"points":points,"expected_revision":s.revision()})).unwrap();
        };
        track(5 * MM, 5 * MM, 6 * MM, land);
        track(5 * MM, 6 * MM, 9 * MM, 100_000);
        if bent {
            track(7 * MM, 5 * MM, 6 * MM, land);
            track(7 * MM, 6 * MM, return_x, 100_000);
            let arc = ArcTrack {
                id: Uuid::from_u128(0xa11c_0002),
                layer: top,
                width_nm: 100_000,
                center: Point { x_nm: 9 * MM, y_nm: 6 * MM },
                start: Point { x_nm: 9 * MM, y_nm: 5 * MM },
                end: Point { x_nm: 9 * MM, y_nm: 7 * MM },
                direction: Direction::Clockwise,
            };
            s.apply(SET_ARCS, &json!({"board":board,"expected_revision":s.revision(),"arcs":[arc]})).unwrap();
        } else {
            track(5 * MM, 9 * MM, 10 * MM, land);
        }
        let revision = s.revision();
        for limit in [150_000, 100_001, 100_000] {
            let params = json!({"board":board,"min_connection_width_nm":limit});
            let response = s.execute(CHECK_DESIGN, &params).unwrap();
            let report = &response["design_check"];
            let necks = findings(report, "connection_width");
            assert_eq!(necks.len(), usize::from(bridge && limit > 100_000), "bent={bent}, land={land}, return={return_x}, limit={limit}: {report:#}");
            if let Some(neck) = necks.first() {
                assert_eq!(neck["measure"], json!({"value":100_000,"limit":limit,"layer":top}));
                let x = neck["at"]["x_nm"].as_i64().unwrap();
                let y = neck["at"]["y_nm"].as_i64().unwrap();
                let on_run = (6 * MM..=9 * MM).contains(&x) && (y == 5 * MM || (bent && y == 7 * MM));
                let on_arc = bent && x >= 9 * MM && ((x - 9 * MM) as f64).hypot((y - 6 * MM) as f64).round() as i64 == MM;
                assert!(on_run || on_arc, "{neck:#}");
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(&serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
            assert_eq!(s.revision(), revision);
        }
    }
}

#[test]
fn direct_pad_contacts_use_the_combined_strip_width() {
    let s = contact_board(crate::board::definition::PadShape::Rectangle, MM, 80_000, [[5_500_000, 5_040_000], [5_500_000, 5_100_000]]);
    let mut pads: Vec<_> = view(&s).footprints().map(|fp| format!("{}:1", fp.id)).collect();
    pads.sort();
    for (limit, count) in [(100_000, 0), (140_000, 0), (150_000, 1)] {
        let params = json!({"min_copper_sliver_nm":limit});
        let report = check(&s, params.clone());
        let strips = findings(&report, "copper_sliver");
        assert_eq!(strips.len(), count, "{report:#}");
        if let Some(strip) = strips.first() {
            assert_eq!(strip["items"], json!(pads));
            assert_eq!(strip["measure"]["value"], 140_000);
        }
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

#[test]
fn grazing_round_pad_and_track_have_a_neck_even_when_opening_removes_nothing() {
    for (start, limit, count) in [(5_240_000, 150_000, 1), (5_240_000, 100_000, 0), (5_240_000, 100_001, 1), (5_270_000, 150_000, 0)] {
        let mut s = contact_board(crate::board::definition::PadShape::Circle, 260_000, 260_000, [[5 * MM, 5 * MM], [15 * MM, 5 * MM]]);
        let top = copper_layers(&s)[0];
        let points = [Point { x_nm: start, y_nm: 5 * MM }, Point { x_nm: 7 * MM, y_nm: 5 * MM }];
        s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":260_000,"points":points,"expected_revision":s.revision()})).unwrap();
        // The common chord is 2 * sqrt(130000² - 120000²), not the 20000 nm overlap.
        check_grazing_contact(&s, limit, (count == 1).then_some((5_120_000, 5_000_000, 100_000)));
    }
}

fn check_grazing_contact(s: &Session, limit: i64, expected: Option<(i64, i64, i64)>) {
    let params = json!({"min_connection_width_nm":limit});
    let report = check(s, params.clone());
    let necks = findings(&report, "connection_width");
    assert_eq!(necks.len(), usize::from(expected.is_some()), "limit={limit}: {report:#}");
    if let Some((x, y, width)) = expected {
        assert_eq!(necks[0]["at"], json!({"x_nm":x,"y_nm":y}));
        assert_eq!(necks[0]["measure"], json!({"value":width,"limit":limit,"layer":copper_layers(s)[0]}));
        assert_eq!(necks[0]["items"].as_array().unwrap().len(), 2);
    }
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
}

#[test]
fn grazing_rectangular_pad_corner_and_round_track_end() {
    // The pad ends at (6, 5.5) mm. Each intersection is sqrt(130000² - 60000²) - 60000 nm
    // from its corner, so the diagonal throat rounds to 78242 nm.
    for offset in [60_000, 100_000] {
        let mut s = contact_board(crate::board::definition::PadShape::Rectangle, MM, 500_000, [[5_500_000, 5_250_000], [15 * MM, 5 * MM]]);
        let top = copper_layers(&s)[0];
        let y_nm = 5_500_000 + offset;
        let points = [Point { x_nm: 6 * MM + offset, y_nm }, Point { x_nm: 7 * MM, y_nm }];
        s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":260_000,"points":points,"expected_revision":s.revision()})).unwrap();
        let neck = (offset == 60_000).then_some((5_972_337, 5_472_337, 78_242));
        check_grazing_contact(&s, 150_000, neck);
        check_grazing_contact(&s, 78_243, neck);
        check_grazing_contact(&s, 78_242, None);
    }
}

#[test]
fn grazing_rectangular_pad_corners() {
    for offset in [430_000, 510_000] {
        let centers = [[5_250_000; 2], [5_250_000 + offset; 2]];
        let s = contact_board(crate::board::definition::PadShape::Rectangle, 500_000, 500_000, centers);
        // 70000 * sqrt(2) nm between the two opposite inside corners.
        let neck = (offset == 430_000).then_some((5_465_000, 5_465_000, 98_995));
        check_grazing_contact(&s, 150_000, neck);
        check_grazing_contact(&s, 98_996, neck);
        check_grazing_contact(&s, 98_995, None);
    }
}

#[test]
fn grazing_neck_survives_a_wide_return_path() {
    let mut s = contact_board(crate::board::definition::PadShape::Circle, 260_000, 260_000, [[5 * MM, 5 * MM], [15 * MM, 5 * MM]]);
    let top = copper_layers(&s)[0];
    let points = [Point { x_nm: 5_240_000, y_nm: 5 * MM }, Point { x_nm: 7 * MM, y_nm: 5 * MM }];
    s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":260_000,"points":points,"expected_revision":s.revision()})).unwrap();
    // Keep the return cap left of the throat. One endpoint of the chord is now
    // on the hole and one on the outside, with copper joining the shoulders below.
    let points =
        [[4_950_000, 5 * MM], [4 * MM, 5 * MM], [4 * MM, 7 * MM], [7 * MM, 7 * MM], [7 * MM, 5 * MM]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":300_000,"points":points,"expected_revision":s.revision()})).unwrap();
    check_grazing_contact(&s, 150_000, Some((5_120_000, 5_000_000, 100_000)));
    check_grazing_contact(&s, 100_000, None);
}

/// A single copper ring pinched to 0.08 mm on one side around an internal cutout is still
/// detected as one `connection_width` violation (even though the opened body stays one island).
#[test]
fn ring_pinch_around_cutout_flags_connection_width() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    let outer = [[5 * MM, 5 * MM], [15 * MM, 5 * MM], [15 * MM, 15 * MM], [5 * MM, 15 * MM]];
    // Hole reaches within 0.08 mm of the right outer edge (x = 14.92 mm vs 15.00 mm).
    let hole = vec![[8 * MM, 8 * MM], [14_920_000, 8 * MM], [14_920_000, 12 * MM], [8 * MM, 12 * MM]];
    add_zone(
        &mut s,
        top,
        &target,
        &outer,
        &[hole],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );
    let report = check(&s, json!({"min_connection_width_nm":100_000}));
    let found = findings(&report, "connection_width");
    assert_eq!(found.len(), 1, "{report:#}");
    assert_eq!(found[0]["message"], "Copper connection width 0.080 mm on Top is below the 0.100 mm rule");
    let at_x = found[0]["at"]["x_nm"].as_i64().unwrap();
    assert!((at_x - 14_960_000).abs() <= 2_000, "marker x={at_x} should sit in the 0.08 mm wall");
    assert!(findings(&check(&s, json!({"min_connection_width_nm":80_000})), "connection_width").is_empty());
}

/// An isolated 0.08 mm copper strip triggers one `copper_sliver` finding at its center under
/// a 0.10 mm rule and passes at 0.08 mm.
#[test]
fn isolated_copper_strip_flags_copper_sliver() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    let strip = [[6 * MM, 10 * MM], [12 * MM, 10 * MM], [12 * MM, 10_080_000], [6 * MM, 10_080_000]];
    let zone_id = add_zone(
        &mut s,
        top,
        &target,
        &strip,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );

    let report = check(&s, json!({"min_copper_sliver_nm":100_000}));
    let found = findings(&report, "copper_sliver");
    assert_eq!(found.len(), 1, "{report:#}");
    assert_eq!(found[0]["items"], json!([zone_id]));
    assert_eq!(found[0]["message"], "Copper sliver width 0.080 mm on Top is below the 0.100 mm rule");
    assert_eq!(found[0]["at"], json!({"x_nm":9 * MM,"y_nm":10_040_000}));
    assert_eq!(report["copper_features"], json!({"min_copper_sliver_nm":100_000}));
    assert_eq!(report["sources"]["min_copper_sliver_nm"]["kind"], "request");
    assert!(findings(&check(&s, json!({"min_copper_sliver_nm":80_000})), "copper_sliver").is_empty());
}

/// An isolated track outside zone fill is a strip of finished copper, not a neck.
#[test]
fn isolated_track_sliver_matches_command_and_budget_one_job() {
    let (mut s, _) = board_with_net();
    let top = copper_layers(&s)[0];
    set_rules(&mut s, json!(Values { min_track_width_nm: 80_000, ..Values::default() }), None).unwrap();
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer":top,
            "width_nm":80_000,
            "points":[{"x_nm":6 * MM,"y_nm":10 * MM},{"x_nm":12 * MM,"y_nm":10 * MM}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let revision = s.revision();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    for (limit, expected) in [(100_000, 1), (80_001, 1), (80_000, 0)] {
        let params = json!({"board":board,"min_connection_width_nm":150_000,"min_copper_sliver_nm":limit});
        let response = s.execute(CHECK_DESIGN, &params).unwrap();
        let report = &response["design_check"];
        assert!(findings(report, "connection_width").is_empty(), "{report:#}");
        let strips = findings(report, "copper_sliver");
        assert_eq!(strips.len(), expected, "{report:#}");
        if let Some(strip) = strips.first() {
            assert_eq!(strip["at"], json!({"x_nm":9 * MM,"y_nm":10 * MM}));
            assert_eq!(strip["measure"], json!({"value":80_000,"limit":limit,"layer":top}));
            assert_eq!(strip["rule_id"], "min_copper_sliver_nm");
            assert_eq!(strip["rule_source"], "sources");
            if limit == 80_001 {
                assert_eq!(strip["message"], "Copper sliver width 0.080000 mm on Top is below the 0.080001 mm rule");
            }
        }
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(&serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Require a marker on a physical centerline, away from the widened bends.
fn on_strip_arm(points: &[Point], at: &serde_json::Value, inset: f64) -> bool {
    let x = at["x_nm"].as_i64().unwrap() as f64;
    let y = at["y_nm"].as_i64().unwrap() as f64;
    points.windows(2).any(|pair| {
        let a = [pair[0].x_nm as f64, pair[0].y_nm as f64];
        let b = [pair[1].x_nm as f64, pair[1].y_nm as f64];
        let d = [b[0] - a[0], b[1] - a[1]];
        let len = d[0].hypot(d[1]);
        let u = [d[0] / len, d[1] / len];
        let rel = [x - a[0], y - a[1]];
        let along = rel[0] * u[0] + rel[1] * u[1];
        let perp = (u[0] * rel[1] - u[1] * rel[0]).abs();
        perp <= 1.0 && along > inset && along < len - inset
    })
}

/// The triangle has two opening contacts per arm and the open turn has two
/// separate tails if the widened bends are mistaken for lands.
#[test]
fn isolated_sliver_elbows_neither_hide_nor_split_a_strip() {
    let triangle = [[5 * MM, 5 * MM], [9 * MM, 5 * MM], [7 * MM, 8_464_102], [5 * MM, 5 * MM]];
    let turn = [[7 * MM, 3 * MM], [5 * MM, 5 * MM], [9 * MM, 5 * MM]];
    for route in [triangle.as_slice(), turn.as_slice()] {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let top = copper_layers(&s)[0];
        let board = view(&s).target.board;
        let points: Vec<_> = route.iter().map(|&[x_nm, y_nm]| Point { x_nm, y_nm }).collect();
        s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":80_000,"points":points,"expected_revision":s.revision()})).unwrap();
        let revision = s.revision();
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        for (limit, expected) in [(100_000, 1), (80_001, 1), (80_000, 0)] {
            for connection in [None, Some(limit), Some(150_000)] {
                let mut params = json!({"board":board,"min_copper_sliver_nm":limit});
                if let Some(width) = connection {
                    params["min_connection_width_nm"] = json!(width);
                }
                let report = &s.execute(CHECK_DESIGN, &params).unwrap()["design_check"];
                assert!(findings(report, "connection_width").is_empty(), "{route:?} {params}: {report:#}");
                let strips = findings(report, "copper_sliver");
                assert_eq!(strips.len(), expected, "{route:?} {params}: {report:#}");
                if let Some(strip) = strips.first() {
                    assert_eq!(strip["measure"], json!({"value":80_000,"limit":limit,"layer":top}));
                    assert_eq!(strip["items"].as_array().unwrap().len(), points.len() - 1);
                    // Even the 135° turn widens for less than 97,000 nm along an arm.
                    assert!(on_strip_arm(&points, &strip["at"], 100_000.0), "{route:?}: {strip:#}");
                }
                let mut job = s.design_check_job(&params).unwrap();
                while !job.step(1) {}
                assert_eq!(&serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
            }
        }
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// Require a marker on an arc centerline, away from its endpoints.
fn on_arc_arm(arc: &crate::board::arc::ArcTrack, at: &serde_json::Value, inset: f64) -> bool {
    use crate::board::arc::Direction;
    use std::f64::consts::TAU;

    let p = [at["x_nm"].as_i64().unwrap() as f64, at["y_nm"].as_i64().unwrap() as f64];
    let c = [arc.center.x_nm as f64, arc.center.y_nm as f64];
    let s = [arc.start.x_nm as f64, arc.start.y_nm as f64];
    let e = [arc.end.x_nm as f64, arc.end.y_nm as f64];
    let r = (s[0] - c[0]).hypot(s[1] - c[1]);
    let rp = (p[0] - c[0]).hypot(p[1] - c[1]);
    if (rp - r).abs() > 1.0 {
        return false;
    }
    let a_s = (s[1] - c[1]).atan2(s[0] - c[0]);
    let a_e = (e[1] - c[1]).atan2(e[0] - c[0]);
    let a_p = (p[1] - c[1]).atan2(p[0] - c[0]);
    let (span, offset) = match arc.direction {
        Direction::Clockwise => ((a_e - a_s).rem_euclid(TAU), (a_p - a_s).rem_euclid(TAU)),
        Direction::Counterclockwise => ((a_s - a_e).rem_euclid(TAU), (a_s - a_p).rem_euclid(TAU)),
    };
    let ang_inset = inset / r;
    offset > ang_inset && offset < span - ang_inset
}

/// Equal-width line/arc (concave and convex inner wall) and arc/arc bends widen
/// only inside their elbow pocket and must give one sliver on a narrow arm rather
/// than splitting the strip into separate tails.
#[test]
fn isolated_arc_bearing_elbows_report_one_sliver() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};

    struct ArcSpec {
        id: u128,
        center: [i64; 2],
        start: [i64; 2],
        end: [i64; 2],
        direction: Direction,
    }

    struct Case {
        name: &'static str,
        line: Option<[[i64; 2]; 2]>,
        arcs: Vec<ArcSpec>,
    }

    let cases = [
        Case {
            name: "line_plus_concave_inner_arc_135",
            line: Some([[9 * MM, 5 * MM], [5 * MM, 5 * MM]]),
            arcs: vec![ArcSpec {
                id: 0xa11c_0101,
                center: [10 * MM, 10 * MM],
                start: [5 * MM, 5 * MM],
                end: [9 * MM, 3 * MM],
                direction: Direction::Clockwise,
            }],
        },
        Case {
            name: "line_plus_convex_inner_arc_135",
            line: Some([[9 * MM, 5 * MM], [5 * MM, 5 * MM]]),
            arcs: vec![ArcSpec {
                id: 0xa11c_0102,
                center: [0, 0],
                start: [5 * MM, 5 * MM],
                end: [7 * MM, MM],
                direction: Direction::Counterclockwise,
            }],
        },
        Case {
            name: "all_arc_bend",
            line: None,
            arcs: vec![
                ArcSpec {
                    id: 0xa11c_0103,
                    center: [10 * MM, 32 * MM],
                    start: [5 * MM, 20 * MM],
                    end: [10 * MM, 19 * MM],
                    direction: Direction::Clockwise,
                },
                ArcSpec {
                    id: 0xa11c_0104,
                    center: [10 * MM, 8 * MM],
                    start: [5 * MM, 20 * MM],
                    end: [10 * MM, 21 * MM],
                    direction: Direction::Counterclockwise,
                },
            ],
        },
    ];

    for case in cases {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let top = copper_layers(&s)[0];
        let board = view(&s).target.board;
        let line_pts: Option<Vec<Point>> = case.line.map(|pts| pts.into_iter().map(|[x_nm, y_nm]| Point { x_nm, y_nm }).collect());
        if let Some(points) = &line_pts {
            s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":80_000,"points":points,"expected_revision":s.revision()})).unwrap();
        }
        let arcs: Vec<ArcTrack> = case
            .arcs
            .iter()
            .map(|spec| ArcTrack {
                id: Uuid::from_u128(spec.id),
                layer: top,
                width_nm: 80_000,
                center: Point { x_nm: spec.center[0], y_nm: spec.center[1] },
                start: Point { x_nm: spec.start[0], y_nm: spec.start[1] },
                end: Point { x_nm: spec.end[0], y_nm: spec.end[1] },
                direction: spec.direction,
            })
            .collect();
        s.apply(SET_ARCS, &json!({"board":board,"expected_revision":s.revision(),"arcs":arcs})).unwrap();
        let expected_items = usize::from(line_pts.is_some()) + arcs.len();
        let revision = s.revision();
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        for (limit, expected) in [(100_000, 1), (80_001, 1), (80_000, 0)] {
            for connection in [None, Some(limit), Some(150_000)] {
                let mut params = json!({"board":board,"min_copper_sliver_nm":limit});
                if let Some(width) = connection {
                    params["min_connection_width_nm"] = json!(width);
                }
                let report = &s.execute(CHECK_DESIGN, &params).unwrap()["design_check"];
                assert!(findings(report, "connection_width").is_empty(), "{} {params}: {report:#}", case.name);
                let strips = findings(report, "copper_sliver");
                assert_eq!(strips.len(), expected, "{} {params}: {report:#}", case.name);
                if let Some(strip) = strips.first() {
                    assert_eq!(strip["measure"], json!({"value":80_000,"limit":limit,"layer":top}), "{}: {strip:#}", case.name);
                    assert_eq!(strip["items"].as_array().unwrap().len(), expected_items, "{}: {strip:#}", case.name);
                    let on_line = line_pts.as_ref().is_some_and(|pts| on_strip_arm(pts, &strip["at"], 100_000.0));
                    let on_arc = arcs.iter().any(|arc| on_arc_arm(arc, &strip["at"], 100_000.0));
                    assert!(on_line || on_arc, "{} marker must sit on a narrow arm outside the elbow: {strip:#}", case.name);
                }
                let mut job = s.design_check_job(&params).unwrap();
                while !job.step(1) {}
                assert_eq!(&serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
            }
        }
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// Real lands on a line/arc bend still anchor a single connection-width bridge (no sliver)
/// and a real pad placed at the bend joint is preserved rather than discarded as an elbow.
#[test]
fn real_lands_on_arc_bearing_elbow_are_preserved() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};
    use crate::board::definition::PadShape;

    // Terminal pads at both ends of an 80,000 nm line/arc bend form one narrow connection.
    // Place the bend to the right so each footprint's second pad (-3 mm in X) stays clear.
    let mut s = contact_board(PadShape::Circle, 140_000, 140_000, [[5 * MM, 5 * MM], [5 * MM, 3 * MM]]);
    let top = copper_layers(&s)[0];
    let board = view(&s).target.board;
    let bridge_line = [Point { x_nm: 5 * MM, y_nm: 5 * MM }, Point { x_nm: 9 * MM, y_nm: 5 * MM }];
    s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":80_000,"points":bridge_line,"expected_revision":s.revision()})).unwrap();
    let bridge_arc = ArcTrack {
        id: Uuid::from_u128(0xa11c_0105),
        layer: top,
        width_nm: 80_000,
        center: Point { x_nm: 4 * MM, y_nm: 10 * MM },
        start: Point { x_nm: 9 * MM, y_nm: 5 * MM },
        end: Point { x_nm: 5 * MM, y_nm: 3 * MM },
        direction: Direction::Counterclockwise,
    };
    s.apply(SET_ARCS, &json!({"board":board,"expected_revision":s.revision(),"arcs":[bridge_arc]})).unwrap();
    for (conn_limit, sliver_limit) in [(110_000, Some(100_000)), (150_000, None)] {
        let mut params = json!({"board":board,"min_connection_width_nm":conn_limit});
        if let Some(sliver) = sliver_limit {
            params["min_copper_sliver_nm"] = json!(sliver);
        }
        let report = &s.execute(CHECK_DESIGN, &params).unwrap()["design_check"];
        assert!(findings(report, "copper_sliver").is_empty(), "{params}: {report:#}");
        let necks = findings(report, "connection_width");
        assert_eq!(necks.len(), 1, "{params}: {report:#}");
        assert_eq!(necks[0]["measure"], json!({"value":80_000,"limit":conn_limit,"layer":top}));
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(&serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }

    // A 140,000 nm pad placed directly at the bend joint is a real land: the two 4 mm arms
    // protrude from it and must both be kept as protruding slivers rather than merging the pad away.
    let mut s = contact_board(PadShape::Circle, 140_000, 140_000, [[5 * MM, 5 * MM], [20 * MM, 5 * MM]]);
    let top = copper_layers(&s)[0];
    let board = view(&s).target.board;
    let line = [Point { x_nm: 9 * MM, y_nm: 5 * MM }, Point { x_nm: 5 * MM, y_nm: 5 * MM }];
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa11c_0106),
        layer: top,
        width_nm: 80_000,
        center: Point { x_nm: 10 * MM, y_nm: 10 * MM },
        start: Point { x_nm: 5 * MM, y_nm: 5 * MM },
        end: Point { x_nm: 9 * MM, y_nm: 3 * MM },
        direction: Direction::Clockwise,
    };
    s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":80_000,"points":line,"expected_revision":s.revision()})).unwrap();
    s.apply(SET_ARCS, &json!({"board":board,"expected_revision":s.revision(),"arcs":[arc]})).unwrap();
    let params = json!({"board":board,"min_copper_sliver_nm":100_000,"min_connection_width_nm":110_000});
    let report = &s.execute(CHECK_DESIGN, &params).unwrap()["design_check"];
    assert!(findings(report, "connection_width").is_empty(), "{report:#}");
    let strips = findings(report, "copper_sliver");
    assert_eq!(strips.len(), 2, "pad at bend must remain a real land with two protruding arms: {report:#}");
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(1) {}
    assert_eq!(&serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
}

/// The four elbows survive erosion after the straight sections disappear. Their
/// combined centre is in air, and the surviving elbow cores are wider (>0.093 mm)
/// than the 0.080 mm arms. The finding must still report the true 0.080 mm arm width
/// and place Locate on an actual narrow arm outside the widened corners.
#[test]
fn open_square_sliver_marks_copper_after_erosion_splits() {
    let (mut s, _) = board_with_net();
    let top = copper_layers(&s)[0];
    let points = [[6, 5], [5, 5], [5, 9], [9, 9], [9, 5], [8, 5]].map(|[x, y]| Point { x_nm: x * MM, y_nm: y * MM });
    s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":80_000,"points":points,"expected_revision":s.revision()})).unwrap();
    let params = json!({"min_copper_sliver_nm":100_000});
    let report = check(&s, params.clone());
    let strips = findings(&report, "copper_sliver");
    assert_eq!(strips.len(), 1, "{report:#}");
    let strip = strips[0];
    assert_eq!(strip["measure"], json!({"value":80_000,"limit":100_000,"layer":top}), "{strip}");
    assert_eq!(strip["message"], "Copper sliver width 0.080 mm on Top is below the 0.100 mm rule", "{strip}");
    assert!(!strip["items"].as_array().unwrap().is_empty(), "{strip}");
    assert!(on_strip_arm(&points, &strip["at"], 40_000.0), "marker must sit on a narrow arm outside the widened elbows: {strip}");
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    assert!(findings(&check(&s, json!({"min_copper_sliver_nm":80_000})), "copper_sliver").is_empty());
}

/// An isolated uniform circular-arc strip reports its exact radial width on the arc
/// centerline rather than an approximation from eroded cores, and passes at equality.
#[test]
fn isolated_arc_sliver_measures_true_width() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};

    let (mut s, _) = board_with_net();
    let top = copper_layers(&s)[0];
    let board = view(&s).target.board;
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa11c_0004),
        layer: top,
        width_nm: 80_000,
        center: Point { x_nm: 7 * MM, y_nm: 7 * MM },
        start: Point { x_nm: 7 * MM, y_nm: 6 * MM },
        end: Point { x_nm: 7 * MM, y_nm: 8 * MM },
        direction: Direction::Clockwise,
    };
    s.apply(SET_ARCS, &json!({"board":board,"expected_revision":s.revision(),"arcs":[arc]})).unwrap();
    let params = json!({"min_copper_sliver_nm":100_000});
    let report = check(&s, params.clone());
    let strips = findings(&report, "copper_sliver");
    assert_eq!(strips.len(), 1, "{report:#}");
    assert_eq!(strips[0]["measure"], json!({"value":80_000,"limit":100_000,"layer":top}), "{report:#}");
    assert_eq!(strips[0]["at"], json!({"x_nm":8 * MM,"y_nm":7 * MM}), "{report:#}");
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    assert!(findings(&check(&s, json!({"min_copper_sliver_nm":80_000})), "copper_sliver").is_empty());
}

/// A 320-member strip would exceed MAX_CURSOR_LEN if the UUIDs went on the wire.
/// A second layer shares its marker, so comparing only positions would lose a finding.
#[test]
fn copper_cursor_pages_many_segments_and_tied_layers_in_both_hosts() {
    let (mut s, _) = board_with_net();
    set_rules(&mut s, json!(Values { min_track_width_nm: 80_000, ..Values::default() }), None).unwrap();
    let layers = copper_layers(&s);
    let mut add = |layer: Uuid, points: Vec<Point>| {
        s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":80_000,"points":points,"expected_revision":s.revision()})).unwrap();
    };
    for start in [0, 160] {
        add(layers[0], (start..=start + 160).map(|i| Point { x_nm: 2 * MM + i * 90_000, y_nm: 6 * MM }).collect());
    }
    add(layers[1], vec![Point { x_nm: 15_400_000, y_nm: 6 * MM }, Point { x_nm: 17_400_000, y_nm: 6 * MM }]);
    add(layers[0], vec![Point { x_nm: 32 * MM, y_nm: 6 * MM }, Point { x_nm: 34 * MM, y_nm: 6 * MM }]);
    let all = check(&s, json!({"min_copper_sliver_nm":100_000}));
    let strips = findings(&all, "copper_sliver");
    assert_eq!(strips.len(), 3);
    assert_eq!(strips[0]["at"], strips[1]["at"]);
    assert!(strips[..2].iter().any(|v| v["items"].as_array().unwrap().len() == 320));
    let offset = all["violations"].as_array().unwrap().iter().position(|v| v["kind"] == "copper_sliver").unwrap();
    let mut params = json!({"min_copper_sliver_nm":100_000,"limit":1,"offset":offset});
    let mut first = None;
    for (index, strip) in strips.iter().enumerate() {
        let page = check(&s, params.clone());
        assert_eq!(page["offset"], offset + index);
        assert_eq!(&page["violations"][0], *strip);
        assert_eq!(page["fingerprint"], all["fingerprint"]);
        assert!(page.get("stale").is_none());
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), page);
        if index < 2 {
            let next = page["next"].as_str().unwrap();
            assert!(next.len() <= 164 && Cursor::parse(next).is_some());
            first.get_or_insert_with(|| next.to_owned());
            params = json!({"min_copper_sliver_nm":100_000,"limit":1,"after":next});
        }
    }
    // The same ordinal and marker with a changed limit no longer identify the finding.
    let stale = json!({"min_copper_sliver_nm":100_001,"limit":1,"after":first.unwrap()});
    let page = check(&s, stale.clone());
    assert_eq!(page["stale"], true);
    let mut job = s.design_check_job(&stale).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), page);
}

/// At equality the only fitting disk touches all four sides. The center of a slightly
/// eroded trapezoid's bounds is not the center of that disk.
#[test]
fn asymmetric_island_accepts_collapsed_core_at_equality() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    let points = [[0, 0], [300_000, 0], [150_000, 200_000], [0, 200_000]].map(|[x, y]| [6 * MM + x, 10 * MM + y]);
    let id = add_zone(
        &mut s,
        top,
        &target,
        &points,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );
    assert!(findings(&check(&s, json!({"min_copper_sliver_nm":200_000})), "copper_sliver").is_empty());
    let report = check(&s, json!({"min_copper_sliver_nm":200_001}));
    let found = findings(&report, "copper_sliver");
    assert_eq!(found.len(), 1, "{report:#}");
    assert_eq!(found[0]["items"], json!([id]));
}

/// Both a sharp standalone copper wedge (~0.05 mm) and a sharp wedge protruding from a wide
/// copper pour trigger `copper_sliver`, while normal 90° and 45° corners stay quiet.
#[test]
fn sharp_wedges_flag_copper_sliver_while_normal_corners_pass() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    // Standalone 0.05 mm base × 2.0 mm triangular wedge.
    let standalone = [[5 * MM, 5 * MM], [7 * MM, 5_025_000], [5 * MM, 5_050_000]];
    add_zone(
        &mut s,
        top,
        &target,
        &standalone,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );
    // Wide pour with normal 90° corners, one 45° corner, AND one sharp 0.05 mm × 1.5 mm protruding wedge.
    let pour_with_wedge = [
        [10 * MM, 10 * MM],
        [14 * MM, 10 * MM],
        [14 * MM, 11_975_000],
        [15_500_000, 12 * MM],
        [14 * MM, 12_025_000],
        [14 * MM, 14 * MM],
        [10 * MM, 14 * MM],
        [10 * MM, 12 * MM],
        [8 * MM, 10 * MM], // 45° corner at (8, 10) mm
    ];
    add_zone(
        &mut s,
        top,
        &target,
        &pour_with_wedge,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );

    let report = check(&s, json!({"min_copper_sliver_nm":100_000}));
    let found = findings(&report, "copper_sliver");
    assert_eq!(found.len(), 2, "expected standalone wedge + protruding wedge only (not 90°/45° corners): {report:#}");
    assert!(found.iter().any(|v| v["at"]["x_nm"].as_i64().unwrap() < 8 * MM), "missing standalone wedge: {found:#?}");
    assert!(found.iter().any(|v| v["at"]["x_nm"].as_i64().unwrap() >= 14 * MM), "missing protruding wedge: {found:#?}");
}

/// A clean board with normal pads, tracks, vias, 90°/45° copper pours, and a narrow solder-mask
/// drawing produces zero `connection_width` and zero `copper_sliver` findings.
#[test]
fn clean_board_and_mask_layer_slivers_stay_quiet() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    // Wide pour with 90° and 45° corners.
    let clean_pour = [[5 * MM, 5 * MM], [12 * MM, 5 * MM], [12 * MM, 12 * MM], [7 * MM, 12 * MM], [5 * MM, 10 * MM]];
    add_zone(
        &mut s,
        top,
        &target,
        &clean_pour,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );
    // Normal 0.25 mm track and 0.6 mm via.
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer":top,
            "width_nm":250_000,
            "points":[{"x_nm":16 * MM,"y_nm":8 * MM},{"x_nm":24 * MM,"y_nm":8 * MM}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    s.apply(ADD_VIA, &json!({"at":{"x_nm":24 * MM,"y_nm":8 * MM},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}))
        .unwrap();
    // Narrow 0.05 mm stroked strip on solder mask (must be ignored by copper sliver rule).
    if let Some(mask_layer) = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Mask) {
        let mask_strip =
            [[20 * MM, 20 * MM], [24 * MM, 20 * MM], [24 * MM, 20_040_000], [20 * MM, 20_040_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        s.apply(ADD_DRAWING, &json!({"layer":mask_layer.id,"points":mask_strip,"closed":true,"stroke_nm":50_000,"expected_revision":s.revision()}))
            .unwrap();
    }

    let report = check(&s, json!({"min_connection_width_nm":150_000,"min_copper_sliver_nm":150_000}));
    assert!(findings(&report, "connection_width").is_empty(), "{report:#}");
    assert!(findings(&report, "copper_sliver").is_empty(), "{report:#}");
}

/// Inner copper layers are checked and named in finding messages.
#[test]
fn inner_copper_layer_necks_and_slivers_are_checked() {
    let (mut s, target) = board_with_net();
    let (inner, inner_name) = inner_layer(&s);
    let strip = [[8 * MM, 8 * MM], [12 * MM, 8 * MM], [12 * MM, 8_070_000], [8 * MM, 8_070_000]];
    add_zone(
        &mut s,
        inner,
        &target,
        &strip,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );
    let report = check(&s, json!({"min_copper_sliver_nm":100_000}));
    let found = findings(&report, "copper_sliver");
    assert_eq!(found.len(), 1, "{report:#}");
    assert!(found[0]["message"].as_str().unwrap().contains(&inner_name), "{found:#?}");
    assert!(found[0]["message"].as_str().unwrap().contains("0.070 mm"), "{found:#?}");
}

/// Unset rules add no findings, report fields or sources, and saved defaults without them keep
/// their exact bytes. Setting and clearing the rules round-trips and restores those bytes,
/// omitting `copper_features` keeps saved rules, and requests cannot weaken saved values.
#[test]
fn unset_copper_feature_rules_keep_reports_and_saved_bytes() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    let strip = [[6 * MM, 10 * MM], [12 * MM, 10 * MM], [12 * MM, 10_080_000], [6 * MM, 10_080_000]];
    add_zone(
        &mut s,
        top,
        &target,
        &strip,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );

    let report = check(&s, json!({}));
    assert!(report.get("copper_features").is_none());
    assert!(report["sources"].get("min_connection_width_nm").is_none());
    assert!(report["sources"].get("min_copper_sliver_nm").is_none());
    assert!(findings(&report, "connection_width").is_empty());
    assert!(findings(&report, "copper_sliver").is_empty());

    set_rules(&mut s, json!(Values::default()), None).unwrap();
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&plain);
    assert!(!String::from_utf8_lossy(&plain[&path]).contains("copper_features"));
    let revision = s.revision();
    set_rules(&mut s, json!(Values::default()), Some(json!({}))).unwrap();
    assert_eq!(s.revision(), revision, "empty copper_features on a board without them is no change");

    set_rules(&mut s, json!(Values::default()), Some(json!({"min_connection_width_nm":150_000,"min_copper_sliver_nm":100_000}))).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(
        String::from_utf8_lossy(&saved[&path]).contains("\"copper_features\":{\"min_connection_width_nm\":150000,\"min_copper_sliver_nm\":100000}")
    );
    let revision = s.revision();
    for positional in [json!([]), json!([150_000]), json!([150_000, 100_000])] {
        let result = set_rules(&mut s, json!(Values::default()), Some(positional));
        assert!(matches!(result, Err(CommandError::InvalidParams(_))));
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    }
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let effective = reopened.board_view(reopened.board_target().unwrap()).unwrap().effective_rules();
    assert_eq!((effective.copper_features.min_connection_width_nm, effective.copper_features.min_copper_sliver_nm), (Some(150_000), Some(100_000)));
    assert!(matches!(effective.sources["min_copper_sliver_nm"], crate::board::rules::Source::Board { .. }));

    let report = check(&s, json!({}));
    assert_eq!(findings(&report, "copper_sliver").len(), 1, "saved rules apply: {report:#}");
    assert!(s.check_design(&json!({"min_copper_sliver_nm":50_000})).is_err(), "a request cannot weaken a saved minimum");
    let tighter = check(&s, json!({"min_copper_sliver_nm":120_000}));
    assert_eq!(tighter["copper_features"]["min_copper_sliver_nm"], 120_000);
    assert_eq!(tighter["sources"]["min_copper_sliver_nm"]["kind"], "request");

    // Omitting `copper_features` on a later rules edit preserves the saved values.
    set_rules(&mut s, json!(Values { clearance_nm: 250_000, ..Values::default() }), None).unwrap();
    assert_eq!(view(&s).effective_rules().copper_features.min_connection_width_nm, Some(150_000));
    set_rules(&mut s, json!(Values::default()), Some(json!({}))).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);

    for bad in
        [json!({"min_copper_sliver_nm":-1}), json!({"min_copper_sliver_nm":null}), json!({"min_copper_sliver_nm":"0.1 mm"}), json!({"other_nm":1})]
    {
        assert!(set_rules(&mut s, json!(Values::default()), Some(bad)).is_err());
    }
    assert!(set_rules(&mut s, json!(null), Some(json!({"min_copper_sliver_nm":1}))).is_err(), "copper_features needs board defaults");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);

    // Malformed persisted `copper_features` records are refused on load.
    let text = String::from_utf8(saved[&path].clone()).unwrap();
    let authored = "\"copper_features\":{\"min_connection_width_nm\":150000,\"min_copper_sliver_nm\":100000}";
    for bad in [
        "\"copper_features\":[]",
        "\"copper_features\":[150000]",
        "\"copper_features\":[150000,100000]",
        "\"copper_features\":{}",
        "\"copper_features\":null",
        "\"copper_features\":{\"min_copper_sliver_nm\":-5}",
        "\"copper_features\":{\"min_copper_sliver_nm\":null}",
    ] {
        let mut documents = saved.clone();
        documents.insert(path.clone(), text.replacen(authored, bad, 1).into_bytes());
        assert!(decode_documents(&documents).is_err(), "malformed {bad} must fail on load");
    }
}

/// The resumable `CheckJob` agrees byte-for-byte with synchronous `check_design` at every
/// budget (`1`, `7`, `256`, `4096`), reports `"Copper features"` progress, leaves the board
/// read-only, and drops cleanly mid-phase without publishing a partial report.
#[test]
fn resumable_job_agrees_across_budgets_and_stays_read_only() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    let dumbbell = [
        [5 * MM, 5 * MM],
        [9 * MM, 5 * MM],
        [9 * MM, 6_960_000],
        [11 * MM, 6_960_000],
        [11 * MM, 5 * MM],
        [15 * MM, 5 * MM],
        [15 * MM, 9 * MM],
        [11 * MM, 9 * MM],
        [11 * MM, 7_040_000],
        [9 * MM, 7_040_000],
        [9 * MM, 9 * MM],
        [5 * MM, 9 * MM],
    ];
    add_zone(
        &mut s,
        top,
        &target,
        &dumbbell,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );
    let strip = [[6 * MM, 12 * MM], [12 * MM, 12 * MM], [12 * MM, 12_080_000], [6 * MM, 12_080_000]];
    add_zone(
        &mut s,
        top,
        &target,
        &strip,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );

    let before_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let before_rev = s.revision();
    for (limit, count) in [(80_000, 0), (80_001, 1)] {
        let params = json!({"min_connection_width_nm":limit,"min_copper_sliver_nm":limit});
        let expected = s.check_design(&params).unwrap();
        assert_eq!(findings(&expected, "connection_width").len(), count, "{expected}");
        assert_eq!(findings(&expected, "copper_sliver").len(), count, "{expected}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), expected);
    }
    let params = json!({"min_connection_width_nm":100_000,"min_copper_sliver_nm":100_000});
    let expected = s.check_design(&params).unwrap();
    assert_eq!(findings(&expected, "connection_width").len(), 1);
    assert_eq!(findings(&expected, "copper_sliver").len(), 1);

    for budget in [1, 7, 256, 4096] {
        let mut job = s.design_check_job(&params).unwrap();
        let mut saw_stage = false;
        let mut steps = 0;
        while !job.step(budget) {
            if job.progress().stage == "Copper features" {
                saw_stage = true;
            }
            steps += 1;
            assert!(steps < 200_000, "budget={budget} failed to terminate");
            assert!(job.take_report().is_none());
            assert!(job.completed_source().is_none());
        }
        assert!(saw_stage || budget >= 256);
        assert!(job.completed_source().is_some());
        let report = job.take_report().unwrap();
        assert_eq!(serde_json::to_value(&report).unwrap(), expected, "budget={budget}");
    }

    // Cancelling mid-phase publishes nothing and leaves board bytes and revision untouched.
    let mut cancelled = s.design_check_job(&params).unwrap();
    while !cancelled.step(1) && cancelled.progress().stage != "Copper features" {}
    assert!(cancelled.take_report().is_none());
    drop(cancelled);
    assert_eq!(s.revision(), before_rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);
}

/// Free-ended dead-end stubs and protruding fingers separated from nearby copper by an air gap
/// must not produce false-positive `connection_width` findings even when `width < limit / 2`.
#[test]
fn free_ended_stubs_across_air_gaps_do_not_flag_connection_width() {
    for stub_end_x in [6_030_000_i64, 7_000_000_i64] {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let outline = [
            [5_000_000, 5_000_000],
            [5_990_000, 5_000_000],
            [5_990_000, 5_025_000],
            [stub_end_x, 5_025_000],
            [stub_end_x, 5_020_000],
            [6_000_000, 5_020_000],
            [6_000_000, 5_000_000],
            [8_000_000, 5_000_000],
            [8_000_000, 6_000_000],
            [5_000_000, 6_000_000],
        ];
        add_zone(
            &mut s,
            top,
            &target,
            &outline,
            &[],
            Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
        );
        let params = json!({"min_connection_width_nm":150_000});
        let report = check(&s, params.clone());
        assert!(findings(&report, "connection_width").is_empty(), "stub_end_x={stub_end_x}: {report:#}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// Bridges as little as 1 nm narrower than their circular vias report one finding in both
/// hosts even when the minimum exceeds the via diameter, and stay quiet at exact equality.
#[test]
fn near_limit_track_between_limit_width_vias_flags_connection_width() {
    for bridge_width in [149_000_i64, 149_999_i64] {
        let (mut s, _target) = board_with_net();
        let top = copper_layers(&s)[0];
        for x in [5 * MM, 7 * MM] {
            s.apply(
                ADD_VIA,
                &json!({"at":{"x_nm":x,"y_nm":5 * MM},"via_diameter_nm":150_000,"via_drill_nm":50_000,"expected_revision":s.revision()}),
            )
            .unwrap();
        }
        s.apply(
            ADD_TRACKS,
            &json!({
                "layer":top,
                "width_nm":bridge_width,
                "points":[{"x_nm":5 * MM,"y_nm":5 * MM},{"x_nm":7 * MM,"y_nm":5 * MM}],
                "expected_revision":s.revision()
            }),
        )
        .unwrap();
        for (limit, count) in [(150_000, 1), (170_000, 1), (bridge_width, 0)] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            assert_eq!(found.len(), count, "bridge_width={bridge_width}, limit={limit}: {report:#}");
            if let Some(v) = found.first() {
                assert_eq!(v["at"], json!({"x_nm":6 * MM,"y_nm":5 * MM}));
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
        }
    }
}

/// Near-limit bridges anchored by 45-degree legal-width tracks or beveled/stepped pours report
/// one `connection_width` finding in both hosts and stay quiet at exact equality.
#[test]
fn near_limit_bridge_with_angled_and_beveled_stepped_shoulders() {
    // (a) Two 150000 nm 45-degree tracks joined by a 149000 nm horizontal track.
    {
        let (mut s, _target) = board_with_net();
        let top = copper_layers(&s)[0];
        for pts in [
            [Point { x_nm: 4 * MM, y_nm: 4 * MM }, Point { x_nm: 5 * MM, y_nm: 5 * MM }],
            [Point { x_nm: 7 * MM, y_nm: 5 * MM }, Point { x_nm: 8 * MM, y_nm: 6 * MM }],
        ] {
            s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":150_000,"points":pts,"expected_revision":s.revision()})).unwrap();
        }
        s.apply(
            ADD_TRACKS,
            &json!({
                "layer":top,
                "width_nm":149_000,
                "points":[{"x_nm":5 * MM,"y_nm":5 * MM},{"x_nm":7 * MM,"y_nm":5 * MM}],
                "expected_revision":s.revision()
            }),
        )
        .unwrap();
        for (limit, count) in [(150_000, 1), (149_000, 0)] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            assert_eq!(found.len(), count, "45-deg limit={limit}: {report:#}");
            if let Some(v) = found.first() {
                assert_eq!(v["message"], "Copper connection width 0.149 mm on Top is below the 0.150 mm rule");
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
        }
    }

    // (b) Beveled/tapered 150000 nm pour and stepped 149500 nm shelf into a 149000 nm bridge.
    let outlines = [
        // 100 um beveled taper on both ends.
        vec![
            [5_000_000, 5_000_000],
            [6_000_000, 5_000_000],
            [6_100_000, 5_000_500],
            [7_000_000, 5_000_500],
            [7_100_000, 5_000_000],
            [8_100_000, 5_000_000],
            [8_100_000, 5_150_000],
            [7_100_000, 5_150_000],
            [7_000_000, 5_149_500],
            [6_100_000, 5_149_500],
            [6_000_000, 5_150_000],
            [5_000_000, 5_150_000],
        ],
        // 149500 nm shelf stepping into a 149000 nm bridge.
        vec![
            [5_000_000, 5_000_000],
            [6_000_000, 5_000_000],
            [6_000_000, 5_000_250],
            [6_200_000, 5_000_250],
            [6_200_000, 5_000_500],
            [7_200_000, 5_000_500],
            [7_200_000, 5_000_250],
            [7_400_000, 5_000_250],
            [7_400_000, 5_000_000],
            [8_400_000, 5_000_000],
            [8_400_000, 5_150_000],
            [7_400_000, 5_150_000],
            [7_400_000, 5_149_750],
            [7_200_000, 5_149_750],
            [7_200_000, 5_149_500],
            [6_200_000, 5_149_500],
            [6_200_000, 5_149_750],
            [6_000_000, 5_149_750],
            [6_000_000, 5_150_000],
            [5_000_000, 5_150_000],
        ],
    ];
    for outline in outlines {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let id = add_zone(
            &mut s,
            top,
            &target,
            &outline,
            &[],
            Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
        );
        for (limit, count) in [(150_000, 1), (149_000, 0)] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            assert_eq!(found.len(), count, "{report:#}");
            if let Some(v) = found.first() {
                assert_eq!(v["items"], json!([id]));
                assert_eq!(v["message"], "Copper connection width 0.149 mm on Top is below the 0.150 mm rule");
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
        }
    }
}

/// Legal equal-width single-contact peninsulas ending in a rounded-rectangle pad or circular via
/// must not produce false-positive `connection_width` findings, while a genuine 0.100 mm pinch
/// before the rounded-rectangle pad still reports one finding in both hosts.
#[test]
fn detached_rounded_pad_and_via_peninsulas_report_only_real_pinches() {
    use crate::board::definition::PadShape;
    let solid = || Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() };

    // (a) Legal 0.150 mm track joining a 0.400 mm pour to a 0.150 mm circular via.
    {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let pour = [[5 * MM, 4_800_000], [6 * MM, 4_800_000], [6 * MM, 5_200_000], [5 * MM, 5_200_000]];
        add_zone(&mut s, top, &target, &pour, &[], solid());
        s.apply(
            ADD_VIA,
            &json!({"at":{"x_nm":7 * MM,"y_nm":5 * MM},"via_diameter_nm":150_000,"via_drill_nm":50_000,"expected_revision":s.revision()}),
        )
        .unwrap();
        s.apply(
            ADD_TRACKS,
            &json!({
                "layer":top,
                "width_nm":150_000,
                "points":[{"x_nm":6 * MM,"y_nm":5 * MM},{"x_nm":7 * MM,"y_nm":5 * MM}],
                "expected_revision":s.revision()
            }),
        )
        .unwrap();
        let params = json!({"min_connection_width_nm":150_000});
        let report = check(&s, params.clone());
        assert!(findings(&report, "connection_width").is_empty(), "legal via peninsula: {report:#}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }

    // (b) 0.400 mm pour joined to a 0.150 mm x 0.150 mm RoundedRectangle pad (25% corner radius):
    // 0.150 mm track passes with 0 findings; 0.100 mm track (and a 0.150 -> 0.100 mm stepped pinch)
    // each flag 1 finding (and 0 at 0.100 mm).
    for (entry_width, neck_width, expected_at_150) in [(150_000_i64, 150_000_i64, 0_usize), (100_000, 100_000, 1), (150_000, 100_000, 1)] {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
        let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        let pts = [[0, 0], [40 * MM, 0], [40 * MM, 40 * MM], [0, 40 * MM]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        s.apply(ADD_DRAWING, &json!({"layer":outline_layer,"points":pts,"closed":true,"expected_revision":s.revision()})).unwrap();
        s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":10 * MM,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|sym| sym.id()).collect();
        s.apply(
            crate::CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":s.revision()}),
        )
        .unwrap();

        let components: Vec<_> = s.project().unwrap().components().map(|c| c.id()).collect();
        let std_def = crate::board::definition::basic_components("resistor-0603").unwrap();
        s.apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({
                "component":components[0],
                "library":std_def.library,
                "definition":std_def.id,
                "definition_revision":std_def.revision,
                "mapping":{"1":"1","2":"2"},
                "expected_revision":s.revision()
            }),
        )
        .unwrap();
        s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":components[0],"x_nm":32 * MM,"y_nm":32 * MM,"expected_revision":s.revision()}))
            .unwrap();

        let mut rounded_def = (*crate::board::definition::basic_components("resistor-0402").unwrap()).clone();
        rounded_def.library = "drc-copper-features".into();
        rounded_def.id = "small-rounded-pad".into();
        rounded_def.graphics.clear();
        rounded_def.artwork.clear();
        rounded_def.silkscreen.clear();
        rounded_def.pads[0].center = Point { x_nm: 0, y_nm: 0 };
        rounded_def.pads[0].width_nm = 150_000;
        rounded_def.pads[0].height_nm = 150_000;
        rounded_def.pads[0].shape = PadShape::RoundedRectangle;
        rounded_def.pads[0].corner_radius_nm = 37_500;
        rounded_def.pads[1].center = Point { x_nm: 4 * MM, y_nm: 0 };
        rounded_def.pads[1].width_nm = 400_000;
        rounded_def.pads[1].height_nm = 400_000;
        rounded_def.pads[1].shape = PadShape::Rectangle;
        rounded_def.pads[1].corner_radius_nm = 0;
        rounded_def.validate().unwrap();
        let mut project = s.project().unwrap().clone();
        std::sync::Arc::make_mut(&mut project.board).definitions.insert(rounded_def.key(), std::sync::Arc::new(rounded_def.clone()));
        s.open_snapshot(std::sync::Arc::new(project));

        s.apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({
                "component":components[1],
                "library":rounded_def.library,
                "definition":rounded_def.id,
                "definition_revision":rounded_def.revision,
                "mapping":{"1":"1","2":"2"},
                "expected_revision":s.revision()
            }),
        )
        .unwrap();
        s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":components[1],"x_nm":7 * MM,"y_nm":5 * MM,"expected_revision":s.revision()}))
            .unwrap();
        s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
        let fp = view(&s).footprints().next().unwrap().id;
        let target = json!(view(&s).net_class_target_for_copper(&format!("{fp}:1")).unwrap().unwrap());
        let top = copper_layers(&s)[0];

        let pour = [[5 * MM, 4_800_000], [6 * MM, 4_800_000], [6 * MM, 5_200_000], [5 * MM, 5_200_000]];
        add_zone(&mut s, top, &target, &pour, &[], solid());
        if entry_width == neck_width {
            s.apply(
                ADD_TRACKS,
                &json!({
                    "layer":top,
                    "width_nm":neck_width,
                    "points":[{"x_nm":6 * MM,"y_nm":5 * MM},{"x_nm":7 * MM,"y_nm":5 * MM}],
                    "expected_revision":s.revision()
                }),
            )
            .unwrap();
        } else {
            s.apply(
                ADD_TRACKS,
                &json!({
                    "layer":top,
                    "width_nm":entry_width,
                    "points":[{"x_nm":6 * MM,"y_nm":5 * MM},{"x_nm":6_300_000,"y_nm":5 * MM}],
                    "expected_revision":s.revision()
                }),
            )
            .unwrap();
            s.apply(
                ADD_TRACKS,
                &json!({
                    "layer":top,
                    "width_nm":neck_width,
                    "points":[{"x_nm":6_300_000,"y_nm":5 * MM},{"x_nm":7 * MM,"y_nm":5 * MM}],
                    "expected_revision":s.revision()
                }),
            )
            .unwrap();
        }

        let params = json!({"min_connection_width_nm":150_000});
        let report = check(&s, params.clone());
        let found = findings(&report, "connection_width");
        assert_eq!(found.len(), expected_at_150, "entry={entry_width}, neck={neck_width}: {report:#}");
        if let Some(v) = found.first() {
            assert_eq!(v["message"], "Copper connection width 0.100 mm on Top is below the 0.150 mm rule");
        }
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
        if expected_at_150 == 1 {
            assert!(findings(&check(&s, json!({"min_connection_width_nm":100_000})), "connection_width").is_empty());
        }
    }
}

/// Two 150000 nm L-bent tracks joined by a 149999 nm horizontal bridge report one
/// `connection_width` finding in both hosts under 150000 nm and zero at 149999 nm equality.
#[test]
fn near_limit_bridge_between_l_bent_tracks_flags_connection_width() {
    let (mut s, _target) = board_with_net();
    let top = copper_layers(&s)[0];
    for pts in [
        [Point { x_nm: 5 * MM, y_nm: 5 * MM }, Point { x_nm: 5 * MM, y_nm: 7 * MM }],
        [Point { x_nm: 7 * MM, y_nm: 5 * MM }, Point { x_nm: 7 * MM, y_nm: 7 * MM }],
    ] {
        s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":150_000,"points":pts,"expected_revision":s.revision()})).unwrap();
    }
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer":top,
            "width_nm":149_999,
            "points":[{"x_nm":5 * MM,"y_nm":5 * MM},{"x_nm":7 * MM,"y_nm":5 * MM}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    for (limit, count) in [(150_000, 1), (149_999, 0)] {
        let params = json!({"min_connection_width_nm":limit});
        let report = check(&s, params.clone());
        let found = findings(&report, "connection_width");
        assert_eq!(found.len(), count, "L-bent limit={limit}: {report:#}");
        if let Some(v) = found.first() {
            assert_eq!(v["at"], json!({"x_nm":6 * MM,"y_nm":5 * MM}));
            assert_eq!(v["message"], "Copper connection width 0.149999 mm on Top is below the 0.150000 mm rule");
        }
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// A primary diff branch that already reports a Case-2 detached-via neck must still trigger
/// near-limit bridge recovery (both inner opening and `straight_necks`) for a separate
/// 149000 nm or 149999 nm neck on the same branch.
#[test]
fn primary_diff_with_detached_via_still_recovers_near_limit_bridge() {
    for near_width in [149_000_i64, 149_999_i64] {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let solid = Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() };
        let y_bot = 5_000_000 - near_width / 2;
        let y_top = y_bot + near_width;
        // Wide 0.400 mm lobe [5..6] mm -> 0.100 mm neck [6..7] mm -> 0.150 mm lobe [7..8] mm
        // -> near-limit bridge [8..9] mm -> 0.150 mm lobe [9..10] mm, plus a detached 0.140 mm via
        // sitting on the [7..8] mm lobe so primary diff is one single-contact branch with a via.
        let mut outline = vec![
            [5 * MM, 4_800_000],
            [6 * MM, 4_800_000],
            [6 * MM, 4_950_000],
            [7 * MM, 4_950_000],
            [7 * MM, 4_925_000],
            [8 * MM, 4_925_000],
            [8 * MM, y_bot],
            [9 * MM, y_bot],
            [9 * MM, 4_925_000],
            [10 * MM, 4_925_000],
            [10 * MM, 5_075_000],
        ];
        if y_top < 5_075_000 {
            outline.extend([[9 * MM, 5_075_000], [9 * MM, y_top], [8 * MM, y_top], [8 * MM, 5_075_000]]);
        }
        outline.extend([[7 * MM, 5_075_000], [7 * MM, 5_050_000], [6 * MM, 5_050_000], [6 * MM, 5_200_000], [5 * MM, 5_200_000]]);
        add_zone(&mut s, top, &target, &outline, &[], solid);
        s.apply(
            ADD_VIA,
            &json!({"at":{"x_nm":7_500_000,"y_nm":5 * MM},"via_diameter_nm":140_000,"via_drill_nm":50_000,"expected_revision":s.revision()}),
        )
        .unwrap();
        let params = json!({"min_connection_width_nm":150_000});
        let report = check(&s, params.clone());
        let found = findings(&report, "connection_width");
        assert_eq!(found.len(), 2, "near_width={near_width}: expected both 0.100 mm and near-limit necks: {report:#}");
        assert!(found.iter().any(|v| v["at"]["x_nm"] == 6_500_000), "{found:?}");
        assert!(found.iter().any(|v| v["at"]["x_nm"] == 8_500_000), "{found:?}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// A single narrow neck joining a 0.400 mm circular pad/via to a 0.150 mm circular via
/// (both uniform 0.100 mm and stepped 0.100 -> 0.120 mm tracks) must emit exactly one
/// `connection_width` finding, with identical results in `check_design` and budget-1 `CheckJob`.
#[test]
fn curved_pad_to_limit_via_neck_reports_once() {
    for stepped in [false, true] {
        let (mut s, _) = board_with_net();
        let top = copper_layers(&s)[0];
        s.apply(
            ADD_VIA,
            &json!({"at":{"x_nm":5_800_000,"y_nm":5 * MM},"via_diameter_nm":400_000,"via_drill_nm":150_000,"expected_revision":s.revision()}),
        )
        .unwrap();
        s.apply(
            ADD_VIA,
            &json!({"at":{"x_nm":7 * MM,"y_nm":5 * MM},"via_diameter_nm":150_000,"via_drill_nm":50_000,"expected_revision":s.revision()}),
        )
        .unwrap();
        if stepped {
            s.apply(
                ADD_TRACKS,
                &json!({
                    "layer":top,
                    "width_nm":100_000,
                    "points":[{"x_nm":5_800_000,"y_nm":5 * MM},{"x_nm":6_400_000,"y_nm":5 * MM}],
                    "expected_revision":s.revision()
                }),
            )
            .unwrap();
            s.apply(
                ADD_TRACKS,
                &json!({
                    "layer":top,
                    "width_nm":120_000,
                    "points":[{"x_nm":6_400_000,"y_nm":5 * MM},{"x_nm":7 * MM,"y_nm":5 * MM}],
                    "expected_revision":s.revision()
                }),
            )
            .unwrap();
        } else {
            s.apply(
                ADD_TRACKS,
                &json!({
                    "layer":top,
                    "width_nm":100_000,
                    "points":[{"x_nm":5_800_000,"y_nm":5 * MM},{"x_nm":7 * MM,"y_nm":5 * MM}],
                    "expected_revision":s.revision()
                }),
            )
            .unwrap();
        }
        let params = json!({"min_connection_width_nm":150_000});
        let report = check(&s, params.clone());
        let found = findings(&report, "connection_width");
        assert_eq!(found.len(), 1, "stepped={stepped}: expected 1 finding: {report:#}");
        assert_eq!(found[0]["measure"], json!({"value":100_000,"limit":150_000,"layer":top}), "{found:?}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// A 10 mm long, 45-degree isolated copper strip at `limit - 1 nm` (99,999 nm) vs `limit`
/// (100,000 nm) under `min_copper_sliver_nm = 100_000` must report exactly 1 vs 0 findings
/// and complete in a bounded number of budget-1 `CheckJob` polls.
#[test]
fn near_limit_rotated_isolated_strip_stays_bounded_and_exact() {
    for (width_nm, expected) in [(99_999_i64, 1_usize), (100_000_i64, 0_usize)] {
        let (mut s, _) = board_with_net();
        let top = copper_layers(&s)[0];
        // ~10 mm diagonal track at 45 degrees (7.071 mm in x and y).
        s.apply(
            ADD_TRACKS,
            &json!({
                "layer":top,
                "width_nm":width_nm,
                "points":[{"x_nm":5 * MM,"y_nm":5 * MM},{"x_nm":12_071_068,"y_nm":12_071_068}],
                "expected_revision":s.revision()
            }),
        )
        .unwrap();
        let params = json!({"min_copper_sliver_nm":100_000});
        let report = check(&s, params.clone());
        let found = findings(&report, "copper_sliver");
        assert_eq!(found.len(), expected, "width_nm={width_nm}: {report:#}");
        if expected == 1 {
            assert_eq!(found[0]["measure"], json!({"value":99_999,"limit":100_000,"layer":top}), "{found:?}");
        }
        let mut job = s.design_check_job(&params).unwrap();
        let mut polls = 0_usize;
        while !job.step(1) {
            polls += 1;
            assert!(polls < 20_000, "width_nm={width_nm}: isolated strip search exceeded poll bound");
        }
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// Copper-feature findings carry `measure` and respect board waivers in both `check_design`
/// and budget-1 `CheckJob`.
#[test]
fn copper_feature_findings_carry_measure_and_can_be_waived() {
    let (mut s, _) = board_with_net();
    let top = copper_layers(&s)[0];
    let board = view(&s).target.board;
    s.apply(
        ADD_VIA,
        &json!({"at":{"x_nm":5_800_000,"y_nm":5 * MM},"via_diameter_nm":400_000,"via_drill_nm":150_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(ADD_VIA, &json!({"at":{"x_nm":7 * MM,"y_nm":5 * MM},"via_diameter_nm":400_000,"via_drill_nm":150_000,"expected_revision":s.revision()}))
        .unwrap();
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer":top,
            "width_nm":100_000,
            "points":[{"x_nm":5_800_000,"y_nm":5 * MM},{"x_nm":7 * MM,"y_nm":5 * MM}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let params = json!({"board":board,"min_connection_width_nm":150_000});
    let before = s.check_design(&params).unwrap();
    let found = findings(&before, "connection_width");
    assert_eq!(found.len(), 1, "{before:#}");
    assert_eq!(found[0]["measure"], json!({"value":100_000,"limit":150_000,"layer":top}));
    s.apply(super::waivers::WAIVE_FINDING, &json!({"board":board,"finding":found[0],"reason":"Reviewed neck","expected_revision":s.revision()}))
        .unwrap();
    let after = s.check_design(&params).unwrap();
    assert!(findings(&after, "connection_width").is_empty(), "{after:#}");
    assert_eq!(after["waived"].as_array().map(Vec::len), Some(1), "{after:#}");
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), after);
}

#[test]
fn waiving_the_second_layer_leaves_coincident_copper_findings_on_the_first() {
    let mut s = report_board();
    let mut layers = copper_layers(&s);
    layers.sort();
    let zones: Vec<_> = view(&s).zones().iter().map(|z| z.id).collect();
    for zone in zones {
        s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zone,"layers":layers,"expected_revision":s.revision()})).unwrap();
    }
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    let board = view(&s).target.board;
    let params = json!({"board":board,"min_connection_width_nm":100_000,"min_copper_sliver_nm":100_000});
    let before = check(&s, params.clone());
    for kind in ["connection_width", "copper_sliver"] {
        let rows = findings(&before, kind);
        assert_eq!(rows.len(), 2, "{before:#}");
        assert_eq!(rows[0]["items"], rows[1]["items"]);
        assert_eq!(rows[0]["at"], rows[1]["at"]);
        assert_ne!(rows[0]["measure"]["layer"], rows[1]["measure"]["layer"]);
        s.apply(
            super::waivers::WAIVE_FINDING,
            &json!({"board":board,"finding":rows[1],"reason":"Second layer only","expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let after = check(&s, params.clone());
    super::finding_tests::validate_report(&after);
    let waived = after["waived"].as_array().unwrap();
    assert_eq!(waived.len(), 2, "{after:#}");
    for kind in ["connection_width", "copper_sliver"] {
        let rows = findings(&before, kind);
        assert_eq!(findings(&after, kind), vec![rows[0]]);
        assert!(waived.iter().any(|entry| &entry["finding"] == rows[1]));
    }
    let mut job = s.design_check_job(&params).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), after);
}

/// Six-vertex 160 mm long, 80 µm wide retained L-strip with 120 µm return extent
/// (`min_width_nm = 0`, `min_island_area_nm2 = 0`, `min_copper_sliver_nm = 100_000`)
/// exhausts the primary spatial split cap; the bounded eroded-core fallback must still
/// report one `copper_sliver` finding in both `check_design` and budget-1 `CheckJob`,
/// while legal equality controls (both exact corner-disk equality at 85,356 nm arm width
/// and 100 µm arm width) emit zero findings.
#[test]
fn long_bent_l_strip_reports_once_and_legal_equality_passes() {
    let ox = 5 * MM;
    let oy = 5 * MM;
    // Arm widths: 80 um (max disk 93.73 um < 100 um -> 1 finding),
    // 85,356 nm (max corner disk 100.0008 um >= 100 um, still < 2 * opening_radius -> 0 findings),
    // and 100 um (full-arm equality -> 0 findings).
    for (arm_w_nm, expected) in [(80_000_i64, 1_usize), (85_356_i64, 0_usize), (100_000_i64, 0_usize)] {
        let (mut s, target) = board_with_net_sized(200 * MM, 40 * MM);
        let top = copper_layers(&s)[0];
        let pts = [
            [ox, oy],
            [ox + 160 * MM, oy],
            [ox + 160 * MM, oy + arm_w_nm],
            [ox + arm_w_nm, oy + arm_w_nm],
            [ox + arm_w_nm, oy + 120_000],
            [ox, oy + 120_000],
        ];
        add_zone(
            &mut s,
            top,
            &target,
            &pts,
            &[],
            Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
        );
        let params = json!({"min_copper_sliver_nm":100_000});
        let report = check(&s, params.clone());
        let found = findings(&report, "copper_sliver");
        assert_eq!(found.len(), expected, "arm_w_nm={arm_w_nm}: {report:#}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// A many-edge isolated polygonal island must process at most one slab-normal candidate
/// (heap push or pop) per budget-1 `CheckJob` poll, with zero bulk sorting stalls.
#[test]
fn many_edge_isolated_island_budget_one_bounds_slab_candidates() {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    let n = 128_usize;
    let cx = 20 * MM;
    let cy = 20 * MM;
    let rx = 5.0 * MM as f64;
    let ry = 40_000.0_f64;
    let pts: Vec<[i64; 2]> = (0..n)
        .map(|i| {
            let theta = std::f64::consts::TAU * (i as f64) / (n as f64);
            [cx + (rx * theta.cos()).round() as i64, cy + (ry * theta.sin()).round() as i64]
        })
        .collect();
    add_zone(
        &mut s,
        top,
        &target,
        &pts,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );
    let params = json!({"min_copper_sliver_nm":100_000});
    let report = check(&s, params.clone());
    assert_eq!(findings(&report, "copper_sliver").len(), 1, "{report:#}");
    super::copper_features::reset_slab_candidate_steps();
    let mut job = s.design_check_job(&params).unwrap();
    loop {
        let before = super::copper_features::slab_candidate_steps();
        let done = job.step(1);
        let delta = super::copper_features::slab_candidate_steps() - before;
        assert!(delta <= 1, "slab_below_limit processed {delta} candidates in one budget-1 poll");
        if done {
            break;
        }
    }
    let total = super::copper_features::slab_candidate_steps();
    assert!(total >= n + 32, "expected at least {} candidate steps, got {total}", n + 32);
    assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
}

/// Six-point 160 mm stepped retained solid zone with a legal 100 µm end (60 µm long) and a
/// narrower 159.94 mm run (both 99.990 µm and 99.999 µm): the decisive eroded-core medial-axis
/// check must emit zero `copper_sliver` findings at `min_copper_sliver_nm = 100_000` and one
/// finding at `min_copper_sliver_nm = 100_001` in both `check_design` and budget-1 `CheckJob`.
#[test]
fn long_stepped_zone_with_legal_end_passes_at_limit_and_flags_above() {
    let ox = 5 * MM;
    let oy = 5 * MM;
    for thin_h_nm in [99_990_i64, 99_999_i64] {
        let (mut s, target) = board_with_net_sized(200 * MM, 40 * MM);
        let top = copper_layers(&s)[0];
        let pts = [
            [ox, oy],
            [ox + 160 * MM, oy],
            [ox + 160 * MM, oy + thin_h_nm],
            [ox + 60_000, oy + thin_h_nm],
            [ox + 60_000, oy + 100_000],
            [ox, oy + 100_000],
        ];
        add_zone(
            &mut s,
            top,
            &target,
            &pts,
            &[],
            Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
        );
        for (limit_nm, expected) in [(100_000_i64, 0_usize), (100_001_i64, 1_usize)] {
            let params = json!({"min_copper_sliver_nm":limit_nm});
            let report = check(&s, params.clone());
            let found = findings(&report, "copper_sliver");
            assert_eq!(found.len(), expected, "thin_h_nm={thin_h_nm}, limit_nm={limit_nm}: {report:#}");
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
        }
    }
}

/// Fixture board with both a 0.08 mm pour neck (`connection_width`) and an isolated 0.08 mm
/// copper strip (`copper_sliver`) for report-schema coverage in `finding_tests`.
pub(super) fn report_board() -> Session {
    let (mut s, target) = board_with_net();
    let top = copper_layers(&s)[0];
    let dumbbell = [
        [5 * MM, 5 * MM],
        [9 * MM, 5 * MM],
        [9 * MM, 6_960_000],
        [11 * MM, 6_960_000],
        [11 * MM, 5 * MM],
        [15 * MM, 5 * MM],
        [15 * MM, 9 * MM],
        [11 * MM, 9 * MM],
        [11 * MM, 7_040_000],
        [9 * MM, 7_040_000],
        [9 * MM, 9 * MM],
        [5 * MM, 9 * MM],
    ];
    add_zone(
        &mut s,
        top,
        &target,
        &dumbbell,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );
    let strip = [[5 * MM, 15 * MM], [12 * MM, 15 * MM], [12 * MM, 15_080_000], [5 * MM, 15_080_000]];
    add_zone(
        &mut s,
        top,
        &target,
        &strip,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );
    s
}

/// Long 160 mm pour island whose widest spot is bounded by `y = 0`, `x = 0`, and a convex
/// copper arc of center `(ox + 20_000, oy + 10_000)` and radius `100_000` (cut by a foreign
/// arc track). The unique inscribed disk at `(ox + 50_000, oy + 50_000)` has radius `50_000`
/// (internally tangent to the convex arc, `r < R`): `min_copper_sliver_nm = 100_000` must give
/// 0 findings and `100_001` must give 1 finding in both `check_design` and budget-1 `CheckJob`.
#[test]
fn long_arc_cut_pour_with_internally_tangent_limit_disk_passes_and_flags_above() {
    let ox = 5 * MM;
    let oy = 5 * MM;
    let (mut s, target) = board_with_net_sized(200 * MM, 40 * MM);
    let top = copper_layers(&s)[0];
    let board = s.project().unwrap().board_target().unwrap().board;
    set_rules(
        &mut s,
        json!(Rules { clearance_nm: 50_000 - crate::board::fill::CLEARANCE_RESERVE_NM, min_track_width_nm: 100_000, ..Rules::default() }),
        None,
    )
    .unwrap();
    // Foreign arc track of radius 205_000 (3-4-5 triple × 41_000), width 110_000, and effective
    // fill clearance 50_000 (board clearance + CLEARANCE_RESERVE_NM) leaves an exact inner
    // clearance arc of center (ox + 20_000, oy + 10_000) and radius 100_000 while keeping a
    // 28_000 nm bridge above y = oy into the 160 mm tail.
    let arc = json!({
        "id": Uuid::from_u128(0xa11c_0001),
        "layer": top,
        "width_nm": 110_000,
        "center": {"x_nm": ox + 20_000, "y_nm": oy + 10_000},
        "start": {"x_nm": ox + 184_000, "y_nm": oy + 133_000},
        "end": {"x_nm": ox - 103_000, "y_nm": oy + 174_000},
        "direction": "clockwise"
    });
    s.apply(crate::board::arc::SET_ARCS, &json!({"board": board, "expected_revision": s.revision(), "arcs": [arc]})).unwrap();
    let pts =
        [[ox, oy], [ox + 160 * MM, oy], [ox + 160 * MM, oy + 80_000], [ox + 100_000, oy + 80_000], [ox + 100_000, oy + 120_000], [ox, oy + 120_000]];
    add_zone(
        &mut s,
        top,
        &target,
        &pts,
        &[],
        Options { connection: Connection::Solid, min_island_area_nm2: 0, min_width_nm: 0, ..Options::default() },
    );
    for (limit_nm, expected) in [(100_000_i64, 0_usize), (100_001_i64, 1_usize)] {
        let params = json!({"min_copper_sliver_nm": limit_nm});
        let report = check(&s, params.clone());
        let found = findings(&report, "copper_sliver");
        assert_eq!(found.len(), expected, "limit_nm={limit_nm}: {report:#}");
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// A near-full arc joins its own round caps across the missing sector. The cap centers
/// are 240 µm apart, so their common chord is 2 × sqrt(130² − 120²) = 100 µm long.
#[test]
fn overlapping_arc_caps_form_one_connection_width_neck() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};

    let start = Point { x_nm: 8_197_000, y_nm: 7_120_000 };
    let end = Point { x_nm: 8_197_000, y_nm: 6_880_000 };
    let split = Point { x_nm: 5_797_000, y_nm: 7 * MM };
    for (direction, points) in [
        (Direction::Clockwise, vec![start, end]),
        (Direction::Clockwise, vec![start, split, end]),
        (Direction::Counterclockwise, vec![end, start]),
        (Direction::Counterclockwise, vec![start, end]),
    ] {
        let (mut s, _) = board_with_net();
        let top = copper_layers(&s)[0];
        let board = view(&s).target.board;
        let arcs: Vec<_> = points
            .windows(2)
            .enumerate()
            .map(|(i, pair)| ArcTrack {
                id: Uuid::from_u128(0xa11c_0001 + i as u128),
                layer: top,
                width_nm: 260_000,
                center: Point { x_nm: 7 * MM, y_nm: 7 * MM },
                start: pair[0],
                end: pair[1],
                direction,
            })
            .collect();
        s.apply(SET_ARCS, &json!({"board":board,"expected_revision":s.revision(),"arcs":arcs})).unwrap();
        let short = direction == Direction::Counterclockwise && points[0] == start;
        for limit in [150_000, 100_001, 100_000] {
            let params = json!({"min_connection_width_nm":limit});
            let report = check(&s, params.clone());
            let found = findings(&report, "connection_width");
            let expected = usize::from(!short && limit > 100_000);
            assert_eq!(found.len(), expected, "{arcs:?}, limit={limit}: {report:#}");
            if let Some(v) = found.first() {
                assert_eq!(v["items"], json!(arcs.iter().map(|arc| arc.id).collect::<Vec<_>>()));
                assert_eq!(v["measure"], json!({"value":100_000,"limit":limit,"layer":top}));
                assert_eq!(v["at"], json!({"x_nm":8_197_000,"y_nm":7 * MM}));
            }
            let mut job = s.design_check_job(&params).unwrap();
            while !job.step(1) {}
            assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
        }
    }
}

/// Two opposing round clearance tips cutting into a retained pour form a smooth 100 µm
/// arc-to-arc neck that opening regrows across. Direct curved-throat detection must report
/// one `connection_width` finding at (7, 7) mm under 150 µm, stay quiet at 100 µm equality
/// or when the tips are separated to 150 µm, and match budget-1 `CheckJob`.
#[test]
fn opposing_round_clearance_tips_form_connection_width_neck() {
    for (tip_offset_nm, limit_nm, expected_count) in [(80_000_i64, 150_000_i64, 1_usize), (80_000, 100_000, 0), (105_000, 150_000, 0)] {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        set_rules(&mut s, json!(Values { clearance_nm: 19_998, min_track_width_nm: 20_000, ..Values::default() }), None).unwrap();
        for (y0, y1) in [(4 * MM, 7 * MM - tip_offset_nm), (10 * MM, 7 * MM + tip_offset_nm)] {
            let pts = [Point { x_nm: 7 * MM, y_nm: y0 }, Point { x_nm: 7 * MM, y_nm: y1 }];
            s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":20_000,"points":pts,"expected_revision":s.revision()})).unwrap();
        }
        let zone = add_zone(
            &mut s,
            top,
            &target,
            &[[5 * MM, 5 * MM], [9 * MM, 5 * MM], [9 * MM, 9 * MM], [5 * MM, 9 * MM]],
            &[],
            Options {
                connection: Connection::Solid,
                min_island_area_nm2: 0,
                min_width_nm: 0,
                remove_unconnected_islands: false,
                ..Options::default()
            },
        );
        let params = json!({"min_connection_width_nm": limit_nm});
        let report = check(&s, params.clone());
        let found = findings(&report, "connection_width");
        assert_eq!(found.len(), expected_count, "tip_offset_nm={tip_offset_nm} limit_nm={limit_nm}: {report:#}");
        if let Some(v) = found.first() {
            assert_eq!(v["items"], json!([zone]));
            assert_eq!(v["measure"], json!({"value": 100_000, "limit": limit_nm, "layer": top}));
            assert_eq!(v["at"], json!({"x_nm": 7 * MM, "y_nm": 7 * MM}));
        }
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// A foreign arc cuts a convex wall of radius 605 − 55 − 50 = 500 µm into the zone.
/// The notch tip at (240, 320) µm projects outward to (300, 400) µm on that wall.
#[test]
fn reentrant_corner_to_convex_arc_forms_connection_width_neck() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};

    for (tip, limit, expected) in [([240_i64, 320], 150_000, 1), ([240, 320], 100_000, 0), ([210, 280], 150_000, 0)] {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        let board = view(&s).target.board;
        set_rules(
            &mut s,
            json!(Values { clearance_nm: 50_000 - crate::board::fill::CLEARANCE_RESERVE_NM, min_track_width_nm: 100_000, ..Values::default() }),
            None,
        )
        .unwrap();
        let arc = ArcTrack {
            id: Uuid::from_u128(0xa11c_0001),
            layer: top,
            width_nm: 110_000,
            center: Point { x_nm: 7 * MM, y_nm: 7 * MM },
            start: Point { x_nm: 7_605_000, y_nm: 7 * MM },
            end: Point { x_nm: 6_395_000, y_nm: 7 * MM },
            direction: Direction::Clockwise,
        };
        s.apply(SET_ARCS, &json!({"board":board,"expected_revision":s.revision(),"arcs":[arc]})).unwrap();
        let pts = [[-376, 32], [-200, -100], tip, [-40, -220], [120, -340], [552, 236], [56, 608]].map(|point| point.map(|um| 7 * MM + um * 1_000));
        let zone = add_zone(
            &mut s,
            top,
            &target,
            &pts,
            &[],
            Options {
                connection: Connection::Solid,
                min_island_area_nm2: 0,
                min_width_nm: 0,
                remove_unconnected_islands: false,
                ..Options::default()
            },
        );
        let params = json!({"min_connection_width_nm":limit});
        let report = check(&s, params.clone());
        let found = findings(&report, "connection_width");
        assert_eq!(found.len(), expected, "tip={tip:?} limit={limit}: {report:#}");
        if let Some(v) = found.first() {
            assert_eq!(v["items"], json!([zone]));
            assert_eq!(v["measure"], json!({"value":100_000,"limit":limit,"layer":top}));
            assert_eq!(v["at"], json!({"x_nm":7_270_000,"y_nm":7_360_000}));
        }
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// A square reentrant zone corner facing the interior of a round track-clearance cap forms
/// a 100 µm corner-to-arc neck that opening regrows across. Direct curved-throat detection
/// must report one `connection_width` finding at (7, 7) mm under 150 µm, stay quiet at
/// 100 µm equality or when the cap moves to a 150 µm gap, and match budget-1 `CheckJob`.
#[test]
fn reentrant_corner_to_round_clearance_cap_forms_connection_width_neck() {
    for (cap_dx_nm, cap_dy_nm, limit_nm, expected_count) in
        [(48_000_i64, 64_000_i64, 150_000_i64, 1_usize), (48_000, 64_000, 100_000, 0), (78_000, 104_000, 150_000, 0)]
    {
        let (mut s, target) = board_with_net();
        let top = copper_layers(&s)[0];
        set_rules(&mut s, json!(Values { clearance_nm: 19_998, min_track_width_nm: 20_000, ..Values::default() }), None).unwrap();
        let pts = [Point { x_nm: 7 * MM + cap_dx_nm, y_nm: 10 * MM }, Point { x_nm: 7 * MM + cap_dx_nm, y_nm: 7 * MM + cap_dy_nm }];
        s.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":20_000,"points":pts,"expected_revision":s.revision()})).unwrap();
        let zone = add_zone(
            &mut s,
            top,
            &target,
            &[[5 * MM, 6_960_000], [6_970_000, 6_960_000], [6_970_000, 5 * MM], [9 * MM, 5 * MM], [9 * MM, 9 * MM], [5 * MM, 9 * MM]],
            &[],
            Options {
                connection: Connection::Solid,
                min_island_area_nm2: 0,
                min_width_nm: 0,
                remove_unconnected_islands: false,
                ..Options::default()
            },
        );
        let params = json!({"min_connection_width_nm": limit_nm});
        let report = check(&s, params.clone());
        let found = findings(&report, "connection_width");
        assert_eq!(found.len(), expected_count, "cap=({cap_dx_nm},{cap_dy_nm}) limit_nm={limit_nm}: {report:#}");
        if let Some(v) = found.first() {
            assert_eq!(v["items"], json!([zone]));
            assert_eq!(v["measure"], json!({"value": 100_000, "limit": limit_nm, "layer": top}));
            assert_eq!(v["at"], json!({"x_nm": 7 * MM, "y_nm": 7 * MM}));
        }
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
    }
}

/// Review filters (`severities`, `kinds`, `nets`) and v2 schema validation work identically
/// for `connection_width` and `copper_sliver` in `check_design` and budget-1 `CheckJob`,
/// keeping unfiltered `overall` totals and compact cursor pagination intact.
#[test]
fn copper_features_filter_and_v2_report_match_between_command_and_job() {
    let s = report_board();
    let zone = &view(&s).zones()[0];
    let net_name = s.project().unwrap().borrowed_electrical_connectivity().active_net_name(zone.net).unwrap().to_owned();
    let run = |params: serde_json::Value| {
        let report = check(&s, params.clone());
        super::finding_tests::validate_report(&report);
        let mut job = s.design_check_job(&params).unwrap();
        while !job.step(1) {}
        assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), report);
        report
    };
    let whole = run(json!({"min_connection_width_nm":150_000,"min_copper_sliver_nm":100_000,"kinds":[]}));
    assert_eq!(whole["counts"]["connection_width"], 1);
    assert_eq!(whole["counts"]["copper_sliver"], 1);
    assert_eq!(whole["overall"]["counts"], whole["counts"]);
    assert_eq!(whole["overall"]["total"], whole["total"]);

    let both_kinds = json!(["connection_width", "copper_sliver"]);
    let page1 = run(json!({
        "min_connection_width_nm":150_000,
        "min_copper_sliver_nm":100_000,
        "severities":["error"],
        "kinds":both_kinds,
        "nets":[net_name.clone()],
        "limit":1
    }));
    assert_eq!(page1["total"], 2);
    assert_eq!(page1["overall"]["total"], whole["overall"]["total"]);
    assert_eq!(page1["violations"][0]["kind"], "connection_width");
    let next = page1["next"].as_str().unwrap().to_owned();
    let page2 = run(json!({
        "min_connection_width_nm":150_000,
        "min_copper_sliver_nm":100_000,
        "severities":["error"],
        "kinds":both_kinds,
        "nets":[net_name.clone()],
        "limit":1,
        "after":next,
        "fingerprint":page1["fingerprint"]
    }));
    assert_eq!(page2["offset"], 1);
    assert_eq!(page2["stale"], false);
    assert_eq!(page2["violations"][0]["kind"], "copper_sliver");
    assert!(page2["next"].is_null());

    // Filtering out copper findings keeps their board-wide counts in `overall`.
    for empty_filter in [
        json!({"min_connection_width_nm":150_000,"min_copper_sliver_nm":100_000,"severities":["warning"],"kinds":both_kinds}),
        json!({"min_connection_width_nm":150_000,"min_copper_sliver_nm":100_000,"kinds":both_kinds,"nets":["NoSuchNet"]}),
    ] {
        let hidden = run(empty_filter);
        assert_eq!(hidden["total"], 0);
        assert_eq!(hidden["overall"]["counts"]["connection_width"], 1);
        assert_eq!(hidden["overall"]["counts"]["copper_sliver"], 1);
        assert_eq!(hidden["overall"]["passed"], false);
    }
}
