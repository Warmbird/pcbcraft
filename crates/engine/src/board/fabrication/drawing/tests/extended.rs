use super::*;
use crate::{
    board::{
        definition::{self, CircularNpth, PadShape},
        pad_process::Process,
        user_artwork::{Field, FieldRole},
    },
    schematic_pdf::tests::vector_ink,
};
use std::sync::Arc;
use uuid::Uuid;

/// Original registration pattern. The fourth and fifth placements look like fiducials but
/// differ in the case of the marker. They are board-only too, and one adds an NPTH T1.
fn add_marks(s: &mut Session) {
    let mut snapshot = s.snapshot().unwrap();
    let project = Arc::make_mut(&mut snapshot);
    let board = Arc::make_mut(&mut project.board);
    for (id, reference, x, bottom, rotation) in [
        (101, "F3", 3_000_000, true, 90),
        (102, "F2", 8_000_000, false, 90),
        (103, "F1", 13_000_000, false, 180),
        (104, "F4", 17_000_000, false, 0),
        (105, "F5", 21_000_000, false, 0),
    ] {
        let mut def = (*definition::basic_components("resistor-0402").unwrap()).clone();
        def.format = definition::USER_ARTWORK_FORMAT.into();
        def.library = "registration".into();
        def.id = format!("fiducial-{id}");
        def.name = "Fiducial".into();
        def.fields = vec![Field {
            id: "role".into(),
            name: if id == 104 { "PCBcraft:role" } else { "pcbcraft:role" }.into(),
            value: if id == 105 { "Fiducial" } else { "fiducial" }.into(),
            role: FieldRole::Custom,
            visible: false,
            layer: None,
            at: None,
            style: None,
        }];
        def.pads.truncate(1);
        let pad = &mut def.pads[0];
        pad.center = Point { x_nm: 500_001, y_nm: 250_000 };
        pad.shape = PadShape::Circle;
        pad.width_nm = 800_000;
        pad.height_nm = 800_000;
        pad.corner_radius_nm = 0;
        pad.process = Some(Process { mask_margin_nm: Some(100_000), ..Process::default() });
        if id == 104 {
            def.non_plated_holes.push(CircularNpth {
                center: Point { x_nm: 0, y_nm: 2_000_000 },
                diameter_nm: 300_000,
                machining: Vec::new(),
                finished_hole: None,
            });
        }
        def.validate().unwrap();
        let placement = serde_json::from_value(json!({"id":id, "board_reference":reference, "library":def.library, "definition":def.id,
            "definition_revision":def.revision, "mapping":{}, "unconnected_pads":["1"], "x_nm":x, "y_nm":5_000_000, "bottom":bottom, "rotation":rotation})).unwrap();
        board.definitions.insert(def.key(), Arc::new(def));
        board.append(placement).unwrap();
    }
    project.numeric_id_high_water = Some(105);
    s.open_snapshot(snapshot);
}

/// Place one through, two blind and one buried via, all using T1 at the same drill size.
/// A fourth, unused catalog entry must not contribute a drill row or stroke.
fn four_layer() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
    let mut setup = serde_json::to_value(view(&s).setup().unwrap()).unwrap();
    let stack = &mut setup["stackup"];
    stack["finished_thickness_nm"] = json!(1_600_000);
    stack["finished_thickness_tolerance_nm"] = json!(100_000);
    stack["declared_minimum_thickness_nm"] = json!(1_450_000);
    stack["strata"][0]["role"] = json!("mixed");
    stack["strata"][0]["base_copper"] = json!({"weight_milli_oz":500});
    stack["strata"][1]["material"] = json!("Test laminate");
    stack["front_solder_mask"] = json!({"material":"Mask A", "thickness_nm":20_000, "dk_millionths":3_800_000, "df_millionths":24_000});
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    let layers = copper_order(view(&s).setup().unwrap());
    let types: Vec<_> = [("through", 0, 3), ("blind", 0, 1), ("buried", 1, 2), ("blind", 2, 3)]
        .iter()
        .enumerate()
        .map(|(i, &(kind, a, b))| {
            json!({"id":Uuid::from_u128(1000 + i as u128), "name":format!("Process {i}"), "kind":kind, "start":layers[a], "end":layers[b],
            "diameter_nm":700_000, "drill_nm":300_000, "requirements":"Inspect barrels"})
        })
        .collect();
    s.execute(crate::SET_VIA_TYPES, &json!({"via_types":types, "expected_revision":s.revision()})).unwrap();
    outline(&mut s);
    for (x, index) in [(2, 0), (6, 1), (10, 1), (14, 2)] {
        s.execute(ADD_VIA, &json!({"at":{"x_nm":x * 1_000_000,"y_nm":20_000_000},"via_type_id":types[index]["id"],"expected_revision":s.revision()}))
            .unwrap();
    }
    add_marks(&mut s);
    let board = s.project().unwrap().board_target().unwrap().board;
    let via = view(&s).vias().iter().find(|v| v.at.x_nm == 6_000_000).unwrap().id;
    s.apply(crate::SET_VIA_PROTECTION, &json!({"board":board,"board_default":true,"protection":"tented","expected_revision":s.revision()})).unwrap();
    s.apply(crate::SET_VIA_PROTECTION, &json!({"board":board,"vias":[via],"protection":"filled","expected_revision":s.revision()})).unwrap();
    s
}

/// Read the exact values passed to the wrapping renderer, before long numbers split.
#[test]
fn registration_is_explicit_face_aware_and_uses_real_openings() {
    let s = four_layer();
    let table = details::fiducials(view(&s));
    let rows: Vec<Vec<_>> = table
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| match cell {
                    Cell::Text(text) => text.as_str(),
                    _ => panic!("expected text"),
                })
                .collect()
        })
        .collect();
    assert_eq!(
        rows,
        [
            ["F1", "Top", "12.499999", "4.75", "Dia 0.8", "Dia 1"],
            ["F2", "Top", "8.25", "4.499999", "Dia 0.8", "Dia 1"],
            ["F3", "Bottom", "3.25", "5.500001", "Dia 0.8", "Dia 1"],
        ]
    );
    let unmarked = view(&fixture()).fabrication_drawing().unwrap();
    assert!((0..unmarked.pages).flat_map(|page| texts(&unmarked.bytes, page)).any(|(text, _)| text == "None"));
}

/// Check actual vector endpoints against the PDF's labeled copper guides, not just model data.
#[test]
fn equal_tools_link_to_distinct_copper_spans() {
    let drawing = view(&four_layer()).fabrication_drawing().unwrap();
    let bytes = &drawing.bytes;
    // Layer-pair names wrap before T1 in the table; the side view prints the full label.
    for (tool, count, plating) in
        [("PTH T1", "1", "Plated"), ("PTH L1-L2", "2", "Blind"), ("PTH L2-L3", "1", "Buried"), ("NPTH T1", "1", "Non-plated")]
    {
        assert_eq!(line(bytes, tool), [tool, "0.300", plating, count, "0"]);
    }
    assert_eq!(line(bytes, "Total"), ["Total", "5", "0"]);
    let objects = objects(bytes);
    let pages = kids(&objects);
    let page = *pages.iter().find(|&&p| text_runs(&objects, p).iter().any(|(t, _)| t.starts_with("Plated drill spans"))).unwrap();
    let runs = text_runs(&objects, page);
    let ink = vector_ink(&objects, page).join("");
    let at = |name: &str| runs.iter().find(|(t, _)| t == name).unwrap().1;
    let y = |name| at(name)[5] + TEXT / 2.;
    let left = at("L1")[4];
    for (dx, name, start, end) in [(50., "PTH T1", "L1", "L4"), (110., "PTH L1-L2 T1", "L1", "L2"), (170., "PTH L2-L3 T1", "L2", "L3")] {
        let x = left + dx;
        // The PDF matrix gives the lower left, not the center. Long labels fit a 56-point cell.
        let width = Page::new(PAPER).text_width(TEXT, name).unwrap();
        let height = TEXT * (56. / width).min(1.);
        let left = x - width.min(56.) / 2.;
        let baseline = y("L1") + 12. - height / 2.;
        assert!(runs.iter().any(|(t, m)| t == name && (m[5] - baseline).abs() < 0.01 && (m[4] - left).abs() < 0.01), "{name}");
        assert!(ink.contains(&format!("2.00000 w\n{x:.5} {:.5} m\n{x:.5} {:.5} l", y(start), y(end))), "{name}");
    }
    assert_eq!(ink.matches("\n2.00000 w\n").count(), 9, "three strokes with two caps each");
}

/// Match the GUI's BoardView bytes to read-only command output, with no new history step.
#[test]
fn four_layer_export_is_repeatable_and_prints_authored_requirements() {
    let mut s = four_layer();
    let snapshot = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len(), s.redo.len());
    let drawing = view(&s).fabrication_drawing().unwrap();
    let reply = s.execute(EXPORT_FABRICATION_DRAWING, &json!({})).unwrap();
    assert_eq!(history, (s.revision(), s.undo.len(), s.redo.len()));
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(snapshot);
    let again = reader.execute(EXPORT_FABRICATION_DRAWING, &json!({})).unwrap();
    assert_eq!(reply["file"], again["file"]);
    assert_eq!(drawing.bytes, base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap());
    let runs: Vec<_> = (0..drawing.pages).flat_map(|page| texts(&drawing.bytes, page)).collect();
    assert!(runs.iter().all(|(_, m)| m[5] >= MARGIN - TEXT && m[5] < PAPER[1] - MARGIN));
    let words: Vec<_> = runs.iter().map(|(t, _)| t.as_str()).collect();
    for label in ["F1", "F2", "F3", "Bottom", "Dia 1", "Dia 0.8"] {
        assert!(words.contains(&label), "{label}");
    }
    let requirements = &words[words.iter().position(|t| t.starts_with("Fabrication requirements")).unwrap()..];
    for field in ["Surface finish", "IPC fabrication class", "Solder mask ink color", "Silkscreen ink color", "Impedance-control notes"] {
        assert!(requirements.windows(2).any(|pair| pair == [field, UNKNOWN]), "{field}: {requirements:?}");
    }
    let text = requirements.join(" ");
    for expected in [
        "1.6 ±0.1",
        "1.45",
        "Mixed; foil 0.5 oz",
        "Test laminate",
        "Mask A; thickness 0.02; Dk 3.8; Df 0.024",
        "Top, Bottom",
        "Process 3",
        "Inspect barrels",
        "Default protection Tented",
        "L1-L2 at X 6, Y 20: Filled",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
}

/// Measure effective copper and mask contours in their local land axes rather than nominal
/// dimensions or rotated board-axis boxes: chamfered offset, trapezoid taper, polygon stroke,
/// compound pad and pad-owned copper extension on a circular pad.
#[test]
fn fiducial_openings_measure_physical_contours_in_local_axes() {
    use crate::{
        board::{
            compound_pad::{Anchor, CompoundPad, Primitive},
            padstack::{LandGeometry, LayerFeature, OffsetLand, PadStack},
            user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    outline(&mut s);

    let mut snapshot = s.snapshot().unwrap();
    let project = Arc::make_mut(&mut snapshot);
    let board = Arc::make_mut(&mut project.board);
    let make = |id: u64, shape: PadShape, width_nm: i64, height_nm: i64, pad_rotation: u16, margin: i32| {
        let mut def = (*definition::basic_components("resistor-0402").unwrap()).clone();
        def.format = definition::USER_ARTWORK_FORMAT.into();
        def.library = "registration".into();
        def.id = format!("shaped-fid-{id}");
        def.fields = vec![Field {
            id: "role".into(),
            name: "pcbcraft:role".into(),
            value: "fiducial".into(),
            role: FieldRole::Custom,
            visible: false,
            layer: None,
            at: None,
            style: None,
        }];
        def.pads.truncate(1);
        let pad = &mut def.pads[0];
        pad.center = Point { x_nm: 0, y_nm: 0 };
        pad.shape = shape;
        pad.width_nm = width_nm;
        pad.height_nm = height_nm;
        pad.rotation = pad_rotation;
        pad.corner_radius_nm = 0;
        pad.process = (margin != 0).then_some(Process { mask_margin_nm: Some(margin), ..Process::default() });
        def
    };

    // 1. Chamfered rectangle from fabrication/tests.rs with +0.1 mm mask margin, non-cardinal rotation.
    let chamfered = make(
        201,
        PadShape::ChamferedRectangle { rounding_ppm: 200_000, chamfer_ppm: 250_000, chamfered: [true, false, false, false], offset_nm: 0 },
        1_200_000,
        800_000,
        15,
        100_000,
    );
    // 2. Trapezoid with nonzero delta (physical 1.1 x 1 mm vs nominal 1 x 0.8 mm), non-cardinal rotation.
    let trapezoid = make(202, PadShape::Trapezoid { delta_nm: [200_000, 100_000], offset_nm: 0 }, 1_000_000, 800_000, 0, 100_000);
    // 3. Asymmetric polygon with stroke_nm = 0.1 mm and +0.05 mm mask margin (stroke becomes 0.2 mm).
    let polygon = make(
        203,
        PadShape::Polygon {
            points: Arc::from([
                Point { x_nm: -200_000, y_nm: -150_000 },
                Point { x_nm: 400_000, y_nm: -150_000 },
                Point { x_nm: 400_000, y_nm: 250_000 },
                Point { x_nm: -200_000, y_nm: 250_000 },
            ]),
            stroke_nm: 100_000,
        },
        1_000_000,
        1_000_000,
        0,
        50_000,
    );
    // 4. Circular pad extended by pad-owned copper: copper is 1.1 x 0.8 mm (not Dia), mask stays Dia 1.
    let mut extended_circle = make(204, PadShape::Circle, 800_000, 800_000, 0, 100_000);
    extended_circle.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: "1".into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: 0, y_nm: -200_000 }, max: Point { x_nm: 700_000, y_nm: 200_000 } },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    // 5. Compound pad with non-circular lobe on bottom face at non-cardinal rotation.
    let compound_lobe = make(
        205,
        PadShape::Compound {
            geometry: Arc::new(CompoundPad {
                anchor: Anchor::Circle,
                primitives: vec![Primitive::Line { start: Point { x_nm: 0, y_nm: 0 }, end: Point { x_nm: 500_000, y_nm: 0 }, stroke_nm: 200_000 }],
            }),
            offset_nm: 0,
            paste_anchor_height_nm: None,
        },
        400_000,
        400_000,
        0,
        50_000,
    );
    // 6. Compound pad forming an actual concentric circle retains Dia formatting.
    let compound_circle = make(
        206,
        PadShape::Compound {
            geometry: Arc::new(CompoundPad {
                anchor: Anchor::Circle,
                primitives: vec![Primitive::Circle {
                    center: Point { x_nm: 0, y_nm: 0 },
                    end: Point { x_nm: 500_000, y_nm: 0 },
                    stroke_nm: 0,
                    filled: true,
                }],
            }),
            offset_nm: 0,
            paste_anchor_height_nm: None,
        },
        400_000,
        400_000,
        0,
        100_000,
    );

    // 7. Tiny 2 x 2 nm nominal UI envelope on a rotated polygon with no mask margin (inherited mask):
    // quantized nominal corners lose the 15° pose; authored pose keeps the local 1 x 0.5 mm span.
    let tiny_box_polygon = make(
        207,
        PadShape::Polygon {
            points: Arc::from([
                Point { x_nm: -500_000, y_nm: -250_000 },
                Point { x_nm: 500_000, y_nm: -250_000 },
                Point { x_nm: 500_000, y_nm: 250_000 },
                Point { x_nm: -500_000, y_nm: 250_000 },
            ]),
            stroke_nm: 0,
        },
        2,
        2,
        0,
        0,
    );
    // 8. Bottom-face rotated polygon with 2 x 2 nm nominal box and an independent rotated polygon
    // mask override (different authored angle from copper, also 2 x 2 nm nominal box).
    let mut independent_mask_pose = make(
        208,
        PadShape::Polygon {
            points: Arc::from([
                Point { x_nm: -500_000, y_nm: -250_000 },
                Point { x_nm: 500_000, y_nm: -250_000 },
                Point { x_nm: 500_000, y_nm: 250_000 },
                Point { x_nm: -500_000, y_nm: 250_000 },
            ]),
            stroke_nm: 0,
        },
        2,
        2,
        20,
        0,
    );
    independent_mask_pose.pads[0].pad_stack = Some(Box::new(PadStack {
        mounting_mask: Some(LayerFeature::Shape {
            land: OffsetLand {
                geometry: LandGeometry {
                    width_nm: 2,
                    height_nm: 2,
                    rotation: 52,
                    shape: PadShape::Polygon {
                        points: Arc::from([
                            Point { x_nm: -600_000, y_nm: -300_000 },
                            Point { x_nm: 600_000, y_nm: -300_000 },
                            Point { x_nm: 600_000, y_nm: 300_000 },
                            Point { x_nm: -600_000, y_nm: 300_000 },
                        ]),
                        stroke_nm: 0,
                    },
                    corner_radius_nm: 0,
                },
                offset: Point { x_nm: 0, y_nm: 0 },
            },
        }),
        ..PadStack::default()
    }));

    for (id, reference, x, bottom, rotation, def) in [
        (201, "FC", 5_000_000, false, 37, chamfered),
        (202, "FT", 9_000_000, false, 45, trapezoid),
        (203, "FP", 13_000_000, false, 90, polygon),
        (204, "FE", 17_000_000, false, 30, extended_circle),
        (205, "FL", 21_000_000, true, 33, compound_lobe),
        (206, "FO", 25_000_000, true, 22, compound_circle),
        (207, "FQ", 29_000_000, false, 15, tiny_box_polygon),
        (208, "FR", 33_000_000, true, 15, independent_mask_pose),
    ] {
        def.validate().unwrap();
        let placement = serde_json::from_value(json!({"id":id, "board_reference":reference, "library":def.library, "definition":def.id,
            "definition_revision":def.revision, "mapping":{}, "unconnected_pads":["1"], "x_nm":x, "y_nm":10_000_000, "bottom":bottom, "rotation":rotation})).unwrap();
        board.definitions.insert(def.key(), Arc::new(def));
        board.append(placement).unwrap();
    }
    project.numeric_id_high_water = Some(208);
    s.open_snapshot(snapshot);

    let table = details::fiducials(view(&s));
    let rows: Vec<Vec<_>> = table
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| match cell {
                    Cell::Text(text) => text.as_str(),
                    _ => panic!("expected text"),
                })
                .collect()
        })
        .collect();
    assert_eq!(
        rows,
        [
            ["FC", "Top", "5", "10", "1.2 × 0.8", "1.4 × 1"],
            ["FE", "Top", "17", "10", "1.1 × 0.8", "Dia 1"],
            ["FP", "Top", "13", "10", "0.7 × 0.5", "0.8 × 0.6"],
            ["FQ", "Top", "29", "10", "1.000001 × 0.5", "1.000001 × 0.5"],
            ["FT", "Top", "9", "10", "1.1 × 1", "1.3 × 1.2"],
            ["FL", "Bottom", "21", "10", "0.8 × 0.4", "0.9 × 0.5"],
            ["FO", "Bottom", "25", "10", "Dia 1", "Dia 1.2"],
            ["FR", "Bottom", "33", "10", "0.999999 × 0.5", "1.200001 × 0.600001"],
        ]
    );
    let drawing = view(&s).fabrication_drawing().unwrap();
    let words: Vec<_> = (0..drawing.pages).flat_map(|page| texts(&drawing.bytes, page)).map(|(t, _)| t).collect();
    for expected in ["1.4 × 1", "1.3 × 1.2", "0.8 × 0.6", "1.1 × 0.8", "0.9 × 0.5", "Dia 1.2"] {
        assert!(words.iter().any(|word| word == expected), "{expected}: {words:?}");
    }
    let joined = words.join(" ");
    for expected in ["1.000001 × 0.5", "0.999999 × 0.5", "1.200001 × 0.600001"] {
        assert!(joined.contains(expected), "{expected}: {joined}");
    }
    assert!(!joined.contains("1.095336"), "board-axis width leaked: {joined}");
}

/// The requirements page keeps ordered prepreg ply recipes, stock/resin facts and distinct pinned
/// materials apart from finished gap thickness while the compact stackup legend stays abbreviated.
#[test]
fn requirements_page_preserves_ordered_prepreg_constructions_and_pinned_materials() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": s.revision()})).unwrap();
    outline(&mut s);

    let id_a = Uuid::from_u128(5001);
    let id_b = Uuid::from_u128(5002);
    let id_c = Uuid::from_u128(5003);
    let id_d = Uuid::from_u128(0xa1b2_c3d4_0000_0000_0000_0000_0000_0001);
    let id_e = Uuid::from_u128(0xe5f6_0708_0000_0000_0000_0000_0000_0002);
    let mat_ref = |id: Uuid, revision: u32| json!({"id": id, "revision": revision});
    let mut setup = serde_json::to_value(view(&s).setup().unwrap()).unwrap();
    setup["materials"] = json!([
        {"id": id_a, "revision": 1, "name": "FR-4"},
        {"id": id_a, "revision": 2, "name": "FR-4"},
        {"id": id_b, "revision": 1, "name": "FR-4"},
        {"id": id_c, "revision": 1, "name": "CoreMat"},
        {"id": id_c, "revision": 2, "name": "CoreMat"},
        {"id": id_d, "revision": 1, "name": "Bond"},
        {"id": id_e, "revision": 1, "name": "Bond"},
    ]);

    let ply_thin = json!({"id": Uuid::from_u128(6001), "glass_style": "1080", "resin_content_ppm": 550_000, "nominal_thickness_nm": 75_000});
    let ply_thick = json!({"id": Uuid::from_u128(6002), "glass_style": "1080", "resin_content_ppm": 625_000, "nominal_thickness_nm": 100_000});
    let stock_a = json!({"id": Uuid::from_u128(6003), "nominal_thickness_nm": 75_000});
    let stock_b = json!({"id": Uuid::from_u128(6004), "nominal_thickness_nm": 100_000});
    let pinned_ply = |id: u128, mat: Value| {
        json!({"id": Uuid::from_u128(id), "material": mat, "glass_style": "1080", "resin_content_ppm": 550_000, "nominal_thickness_nm": 75_000})
    };

    let strata = setup["stackup"]["strata"].as_array_mut().unwrap();
    strata[1]["construction"] = json!({"kind": "prepreg", "plies": [ply_thin.clone(), ply_thick.clone()]});
    strata[1]["thickness_nm"] = json!(160_000);
    strata[1]["thickness_tolerance_nm"] = json!(20_000);

    strata[3]["construction"] = json!({"kind": "prepreg", "plies": [stock_a, stock_b]});

    strata[5]["construction"] = json!({
        "kind": "prepreg",
        "plies": [
            pinned_ply(6005, mat_ref(id_a, 1)),
            pinned_ply(6006, mat_ref(id_a, 1)),
            pinned_ply(6007, mat_ref(id_a, 2)),
            pinned_ply(6008, mat_ref(id_b, 1)),
            {"id": Uuid::from_u128(6009), "material": mat_ref(id_c, 1), "glass_style": "2116"},
            {"id": Uuid::from_u128(6010), "material": mat_ref(id_c, 2), "glass_style": "2116"},
            {"id": Uuid::from_u128(6011), "material": mat_ref(id_d, 1), "glass_style": "106"},
            {"id": Uuid::from_u128(6012), "material": mat_ref(id_e, 1), "glass_style": "106"},
        ]
    });
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": s.revision()})).unwrap();

    let requirements_text = |drawing: &FabricationDrawing| -> String {
        let words: Vec<_> = (0..drawing.pages).flat_map(|page| texts(&drawing.bytes, page)).map(|(text, _)| text).collect();
        let start = words.iter().position(|text| text.starts_with("Fabrication requirements")).unwrap();
        words[start..].join(" ")
    };

    let forward = view(&s).fabrication_drawing().unwrap();
    let page_one = texts(&forward.bytes, 0).into_iter().map(|(text, _)| text).collect::<Vec<_>>().join(" ");
    assert!(page_one.contains("Prepreg: 2 × 1080"), "compact stackup legend preserved: {page_one}");

    let req = requirements_text(&forward);
    let expected_l1_l2 = "Prepreg: glass 1080, resin 55%, stock 0.075 + glass 1080, resin 62.5%, stock 0.1; finished 0.16, tolerance ±0.02";
    assert!(req.contains(expected_l1_l2), "{req}");
    assert!(!req.contains("0.175"), "stock must never sum into finished gap thickness: {req}");
    assert!(req.contains("Prepreg: stock 0.075 + stock 0.1; finished Not specified, tolerance Not specified"), "{req}");
    assert!(!req.contains("2 × Not specified"), "stock-only plies must not print Not specified: {req}");

    let expected_l3_l4 = "Prepreg: 2 × (FR-4 (..00001389, rev 1), glass 1080, resin 55%, stock 0.075) \
         + FR-4 (..00001389, rev 2), glass 1080, resin 55%, stock 0.075 \
         + FR-4 (..0000138a, rev 1), glass 1080, resin 55%, stock 0.075 \
         + CoreMat (rev 1), glass 2116 \
         + CoreMat (rev 2), glass 2116 \
         + Bond (a1b2c3d4, rev 1), glass 106 \
         + Bond (e5f60708, rev 1), glass 106";
    assert!(req.contains(expected_l3_l4), "{expected_l3_l4}\nin:\n{req}");

    // Reversing the two L1-L2 plies changes the requirements order; also verify labeled core rendering.
    let strata = setup["stackup"]["strata"].as_array_mut().unwrap();
    strata[1]["construction"] = json!({"kind": "prepreg", "plies": [ply_thick, ply_thin]});
    strata[3]["material"] = json!("Main core");
    strata[3]["construction"] = json!({"kind": "core", "material": mat_ref(id_c, 1), "glass_construction": "2x7628"});
    strata[3]["thickness_nm"] = json!(800_000);
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": s.revision()})).unwrap();

    let reversed = view(&s).fabrication_drawing().unwrap();
    assert_ne!(forward.bytes, reversed.bytes);
    let rev_req = requirements_text(&reversed);
    let expected_reversed = "Prepreg: glass 1080, resin 62.5%, stock 0.1 + glass 1080, resin 55%, stock 0.075; finished 0.16, tolerance ±0.02";
    assert!(rev_req.contains(expected_reversed), "{rev_req}");
    assert!(rev_req.contains("Main core; Core: CoreMat (rev 1), glass 2x7628; finished 0.8, tolerance Not specified"), "{rev_req}");
}
