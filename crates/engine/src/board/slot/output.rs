//! Plated slots in the plated drill file, read back with an independent XNC reader rather than
//! matched as strings. The synthetic fixture has four 0.56 x 1.56 mm shell slots, one round
//! non-plated hole and one via, so every file has a known count of each hole kind.
use super::{
    PlatedSlot,
    fixture::{editor, place},
};
use crate::{
    ADD_VIA, EXPORT_FABRICATION, SET_FOOTPRINT_TRANSFORM, Session,
    authoring::{Action, Primitive},
    board::{
        definition::CircularNpth,
        fabrication::{
            Archive, DrillChartRow, DrillPlating, Output,
            review::{LayerRole, Mark, Package},
            supports_gerber_layer, xnc,
        },
        track::tests::view,
    },
    schematic::Point,
};
use serde_json::json;

const SLOT_WIDTH_UM: i64 = 560;
/// Distance between the two cap centres: length minus width.
const SPINE_UM: f64 = 1_000.;
const VIA_DRILL_UM: i64 = 300;
const NPTH_UM: i64 = 500;

/// Local slot axis of each shell land in whole degrees, as the fixture authors it.
fn local_axis(number: &str) -> f64 {
    match number {
        "SH1" | "SH4" => 0.,
        "SH2" | "SH3" => 90.,
        other => panic!("not a shell land: {other}"),
    }
}

fn contents<'a>(files: &'a [Output], suffix: &str) -> &'a str {
    &files.iter().find(|file| file.name.ends_with(suffix)).unwrap_or_else(|| panic!("no {suffix}")).contents
}

/// The slotted package plus a round non-plated hole and a plated via, placed through commands.
fn session() -> Session {
    let mut editor = editor();
    let hole = CircularNpth { center: Point { x_nm: -6_000_000, y_nm: 0 }, diameter_nm: 500_000, machining: Vec::new() };
    editor.execute(editor.revision(), Action::Insert { primitive: Primitive::NonPlatedHole { hole } }).unwrap();
    let mut session = place(&editor.snapshot(), "Synthetic slotted package");
    session
        .apply(
            ADD_VIA,
            &json!({"at":{"x_nm":20_000_000,"y_nm":25_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,
        "expected_revision":session.revision()}),
        )
        .unwrap();
    session
}

/// Each plated slot is one linear rout under the tool of its width, in the plated file only.
/// End points equal the resolved cap centres within 1 um. Independently of that resolution,
/// each rout is centred on its land, is (L - W) long and lies along the authored axis turned
/// by the placement; on these lands (axes 0 and 90 degrees) mirroring keeps the axis line.
#[test]
fn plated_slots_are_routed_in_the_plated_drill_file_at_any_placement() {
    let mut session = session();
    for (side, rotation) in [("front", 0), ("front", 30), ("back", 30), ("back", 90)] {
        let id = view(&session).footprints().next().unwrap().id;
        session
            .apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"footprint":id,"x_nm":10_000_000,"y_nm":10_000_000,"side":side,"rotation":rotation,
            "expected_revision":session.revision()}),
            )
            .unwrap();
        let board = view(&session);
        let footprint = board.footprints().next().unwrap();
        let fabrication = board.fabrication().unwrap();
        let frame = fabrication.origin.frame();
        let near = |at: [i64; 2], point: Point| {
            let point = frame.to_output(point);
            (at[0] * 1_000 - point.x_nm).abs() <= 1_000 && (at[1] * 1_000 - point.y_nm).abs() <= 1_000
        };
        let plated_text = contents(&fabrication.files, "-PTH.drl");
        let plated = xnc::parse(plated_text);
        let non_plated = xnc::parse(contents(&fabrication.files, "-NPTH.drl"));
        let case = format!("{side} {rotation}");

        let slots: Vec<_> = footprint.pads.iter().filter_map(|pad| Some((pad, pad.plated_slot?))).collect();
        assert_eq!(slots.len(), 4, "{case}");
        assert_eq!(plated.routs.len(), 4, "{case}: one rout per slot\n{plated_text}");
        assert_eq!(plated_text.matches("\nM15\n").count(), 4, "{case}");
        assert!(plated_text.ends_with("M16\nG05\nM30\n"), "{case}: drill mode restored\n{plated_text}");
        for (pad, slot) in &slots {
            let [a, b] = slot.cap_centres();
            let routed: Vec<_> = plated
                .routs
                .iter()
                .filter(|(tool, [start, end])| *tool == SLOT_WIDTH_UM && ((near(*start, a) && near(*end, b)) || (near(*start, b) && near(*end, a))))
                .collect();
            assert_eq!(routed.len(), 1, "{case} {}", pad.number);
            let [start, end] = routed[0].1;
            let (dx, dy) = ((end[0] - start[0]) as f64, (end[1] - start[1]) as f64);
            assert!((dx.hypot(dy) - SPINE_UM).abs() <= 1.5, "{case} {}: length {}", pad.number, dx.hypot(dy));
            let middle = [(start[0] + end[0]) * 500, (start[1] + end[1]) * 500];
            let centre = frame.to_output(pad.center);
            assert!((middle[0] - centre.x_nm).abs() <= 1_000 && (middle[1] - centre.y_nm).abs() <= 1_000, "{case} {}", pad.number);
            let (sin, cos) = (local_axis(&pad.number) + f64::from(rotation)).to_radians().sin_cos();
            assert!((dx * sin - dy * cos).abs() <= 2., "{case} {}: off axis", pad.number);
            assert!(!plated.hits.iter().any(|(_, at)| near(*at, pad.center)), "{case}: no round hit at a slot");
        }
        assert_eq!(plated.hits.len(), 1, "{case}: the via is the only round plated hole");
        assert_eq!(plated.hits[0].0, VIA_DRILL_UM);
        assert_eq!(non_plated.routs, [], "{case}: no plated slot crosses into the non-plated file");
        assert_eq!(non_plated.hits.len(), 1, "{case}");
        assert_eq!(non_plated.hits[0].0, NPTH_UM);
    }
}

/// Reopen a generated slotted-board ZIP through the production viewer, retaining the four
/// plated slot strokes, the plated via and the separate non-plated round hit.
#[test]
fn fabrication_review_reopens_a_generated_slotted_zip() {
    let mut session = session();
    let board = view(&session);
    let fabrication = board.fabrication().unwrap();
    let frame = fabrication.origin.frame();
    let archive = Archive::new(&fabrication.files).unwrap();
    let package = Package::read(archive.bytes()).unwrap();
    let plated = package.layers.iter().find(|layer| layer.role == LayerRole::PlatedDrill).unwrap();
    let non_plated = package.layers.iter().find(|layer| layer.role == LayerRole::NonPlatedDrill).unwrap();
    let footprint = board.footprints().next().unwrap();
    assert_eq!(plated.marks.len(), 5);
    for slot in footprint.pads.iter().filter_map(|pad| pad.plated_slot) {
        let [a, b] = slot.cap_centres().map(|point| frame.to_output(point));
        assert_ne!(a, b);
        assert_eq!(
            plated
                .marks
                .iter()
                .filter(|mark| matches!(mark, Mark::Stroke { ends, diameter_nm: 560_000 } if *ends == [a, b] || *ends == [b, a]))
                .count(),
            1
        );
    }
    let via = frame.to_output(Point { x_nm: 20_000_000, y_nm: 25_000_000 });
    assert!(plated.marks.iter().any(|mark| matches!(mark, Mark::Stroke { ends, diameter_nm: 300_000 } if *ends == [via; 2])));
    let hole = frame.to_output(Point { x_nm: 4_000_000, y_nm: 10_000_000 });
    assert!(matches!(non_plated.marks.as_slice(), [Mark::Stroke { ends, diameter_nm: 500_000 }] if *ends == [hole; 2]));
    assert_eq!(plated.tools.iter().map(|tool| (tool.diameter_nm, tool.hits)).collect::<Vec<_>>(), [(300_000, 1), (560_000, 4)]);
    assert_eq!(non_plated.tools[0].hits, 1);
    assert_eq!(
        fabrication.drill_chart.rows,
        [
            DrillChartRow { plating: DrillPlating::Plated, tool: 1, diameter_nm: 300_000, size_mm: "0.300".into(), count: 1 },
            DrillChartRow { plating: DrillPlating::Plated, tool: 2, diameter_nm: 560_000, size_mm: "0.560".into(), count: 4 },
            DrillChartRow { plating: DrillPlating::NonPlated, tool: 1, diameter_nm: 500_000, size_mm: "0.500".into(), count: 1 },
        ]
    );
    let report = session.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    assert_eq!(report["fabrication"]["drill_chart"], json!(fabrication.drill_chart));
}

/// Export the fixture with SH1's slot replaced, through the same editor and placement commands.
fn with_first_slot(width_nm: i64, length_nm: i64) -> Result<Vec<Output>, String> {
    let mut editor = editor();
    let Primitive::Pad { mut pad } = editor.snapshot().objects[&4].clone() else { panic!("expected a shell pad") };
    assert_eq!(pad.number, "SH1");
    pad.plated_slot = Some(PlatedSlot::new(width_nm, length_nm, 0).unwrap());
    editor.execute(editor.revision(), Action::Replace { object: 4, primitive: Primitive::Pad { pad } }).unwrap();
    let session = place(&editor.snapshot(), "Synthetic slotted package");
    view(&session).fabrication().map(|fabrication| fabrication.files)
}

/// A circular slot (length equal to width) is a round hit, never a zero-length rout; distinct
/// cap centres that round together at the 0.001 mm output resolution are refused; a width below
/// half that resolution is refused instead of becoming a zero-diameter tool, and half of it is
/// the smallest tool written.
#[test]
fn degenerate_slots_become_hits_and_unwritable_widths_are_refused() {
    let files = with_first_slot(560_000, 560_000).unwrap();
    let plated = xnc::parse(contents(&files, "-PTH.drl"));
    assert_eq!(plated.routs.len(), 3);
    assert_eq!(plated.hits.iter().filter(|(tool, _)| *tool == SLOT_WIDTH_UM).count(), 1);
    let error = with_first_slot(560_000, 560_400).unwrap_err();
    assert!(error.contains("coincide"), "{error}");
    let error = with_first_slot(499, 1_000_000).unwrap_err();
    assert!(error.contains("rounds to zero") && error.contains("SH1"), "{error}");
    let files = with_first_slot(500, 1_000_000).unwrap();
    let plated = xnc::parse(contents(&files, "-PTH.drl"));
    assert_eq!(plated.routs.iter().filter(|(tool, _)| *tool == 1).count(), 1);
    assert!(contents(&files, "-PTH.drl").contains("C0.001\n"));
}

/// The reader accepts the documented rout sequence and refuses hits in rout mode, so the
/// round-trip checks above cannot pass on a file a CAM reader would misread.
#[test]
fn the_reader_follows_the_published_drill_and_rout_modes() {
    let text = "M48\nMETRIC\nT1C0.500\n%\nG90\nG05\nT1\nX1.000Y2.000\nG00X0.000Y0.000\nM15\nG01X1.500Y-0.250\nM16\nG05\nM30\n";
    let drill = xnc::parse(text);
    assert_eq!(drill.hits, [(500, [1_000, 2_000])]);
    assert_eq!(drill.routs, [(500, [[0, 0], [1_500, -250]])]);
    let hit_in_rout_mode = "M48\nMETRIC\nT1C0.500\n%\nG90\nT1\nG00X0.000Y0.000\nX1.000Y2.000\nM30\n";
    let message = xnc::try_parse(hit_in_rout_mode).unwrap_err();
    assert!(message.contains("drill hit outside drill mode: X1.000Y2.000"), "{message}");
}

/// Moving the placement origin shifts both rout ends and round hits by the origin offset,
/// and updates the shared coordinate-frame identifier without changing other records.
#[test]
fn routed_slots_follow_the_placement_origin() {
    let mut session = session();
    let before = view(&session).fabrication().unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    session
        .apply(
            crate::SET_PLACEMENT_ORIGIN,
            &json!({"board":board,"origin":{"kind":"point","x_nm":10_000_000,"y_nm":-10_000_000},"expected_revision":session.revision()}),
        )
        .unwrap();
    let after = view(&session).fabrication().unwrap();
    let [old_text, new_text] = [&before.files, &after.files].map(|files| contents(files, "-PTH.drl"));
    let (old, new) = (xnc::parse(old_text), xnc::parse(new_text));
    assert_eq!(old.routs.len(), 4);
    let shift = |[x, y]: [i64; 2]| [x - 10_000, y - 10_000];
    assert_eq!(new.routs, old.routs.iter().map(|(tool, ends)| (*tool, ends.map(shift))).collect::<Vec<_>>());
    assert_eq!(new.hits, old.hits.iter().map(|(tool, at)| (*tool, shift(*at))).collect::<Vec<_>>());
    const FRAME: &str = "; #@! TF.SameCoordinates,";
    let [old_frame, new_frame] = [old_text, new_text].map(|text| {
        let value = text.lines().find_map(|line| line.strip_prefix(FRAME)).expect("missing drill coordinate frame");
        uuid::Uuid::parse_str(value).expect("invalid drill coordinate frame UUID")
    });
    assert_ne!(old_frame, new_frame, "moving the origin must change TF.SameCoordinates");
    let commands = |text: &str| {
        text.lines()
            .filter(|line| !line.starts_with('X') && !line.starts_with("G00X") && !line.starts_with("G01X") && !line.starts_with(FRAME))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(commands(old_text), commands(new_text));
}

/// A round plated hole and plated slots of the same finished diameter share one drill tool:
/// the drill chart, XNC reader and production review agree on its opening count.
#[test]
fn round_holes_and_slots_share_a_tool_across_drill_file_chart_and_review() {
    let mut session = session();
    session
        .apply(
            ADD_VIA,
            &json!({"at":{"x_nm":22_000_000,"y_nm":25_000_000},"via_diameter_nm":900_000,"via_drill_nm":560_000,
        "expected_revision":session.revision()}),
        )
        .unwrap();
    let fabrication = view(&session).fabrication().unwrap();
    let plated_text = contents(&fabrication.files, "-PTH.drl");
    let plated = xnc::parse(plated_text);
    assert_eq!(plated.tools.len(), 2, "one 0.300 mm tool and one shared 0.560 mm tool");
    assert_eq!(plated.hits.iter().filter(|(tool, _)| *tool == SLOT_WIDTH_UM).count(), 1);
    assert_eq!(plated.routs.iter().filter(|(tool, _)| *tool == SLOT_WIDTH_UM).count(), 4);
    assert_eq!(
        fabrication.drill_chart.rows[1],
        DrillChartRow { plating: DrillPlating::Plated, tool: 2, diameter_nm: 560_000, size_mm: "0.560".into(), count: 5 }
    );
    let archive = Archive::new(&fabrication.files).unwrap();
    let package = Package::read(archive.bytes()).unwrap();
    let review_plated = package.layers.iter().find(|layer| layer.role == LayerRole::PlatedDrill).unwrap();
    assert_eq!(review_plated.tools.iter().map(|tool| (tool.diameter_nm, tool.hits)).collect::<Vec<_>>(), [(300_000, 1), (560_000, 5)]);
}

/// Configured export with drill and assembly layers passes the production archive read-back on
/// a slotted board; omitting drill skips slot drill validation and leaves the drill chart empty;
/// a refused unwritable slot width leaves the session revision unchanged.
#[test]
fn configured_export_and_unwritable_slot_refusal_preserve_contract() {
    let session = session();
    let board = session.project().unwrap().board_target().unwrap().board;
    let gerber_layers: Vec<_> = view(&session).layers().into_iter().filter(supports_gerber_layer).map(|layer| layer.id).collect();
    let with_drill_and_assembly = json!({
        "configuration": {
            "board": board,
            "name": "Slotted",
            "file_stem": "slotted",
            "gerber_layers": gerber_layers,
            "drill": true,
            "assembly_layers": true,
            "units": "mm",
        }
    });
    let archive = session.export_fabrication_archive(&with_drill_and_assembly).unwrap();
    let reviewed = Package::read(archive.bytes()).unwrap();
    let plated = reviewed.layers.iter().find(|layer| layer.role == LayerRole::PlatedDrill).unwrap();
    assert_eq!(plated.tools.iter().map(|tool| (tool.diameter_nm, tool.hits)).collect::<Vec<_>>(), [(300_000, 1), (560_000, 4)]);

    let mut editor = editor();
    let Primitive::Pad { mut pad } = editor.snapshot().objects[&4].clone() else { panic!("expected a shell pad") };
    pad.plated_slot = Some(PlatedSlot::new(499, 1_000_000, 0).unwrap());
    editor.execute(editor.revision(), Action::Replace { object: 4, primitive: Primitive::Pad { pad } }).unwrap();
    let mut bad = place(&editor.snapshot(), "Synthetic slotted package");
    let revision = bad.revision();
    let bad_board = bad.project().unwrap().board_target().unwrap().board;
    let bad_layers: Vec<_> = view(&bad).layers().into_iter().filter(supports_gerber_layer).map(|layer| layer.id).collect();
    let error = bad.execute(EXPORT_FABRICATION, &json!({})).unwrap_err().to_string();
    assert!(error.contains("rounds to zero") && error.contains("SH1"), "{error}");
    assert_eq!(bad.revision(), revision, "refusing export must not edit the session");
    let no_drill = bad
        .execute(
            EXPORT_FABRICATION,
            &json!({
                "configuration": {
                    "board": bad_board,
                    "name": "GerberOnly",
                    "file_stem": "gerber-only",
                    "gerber_layers": bad_layers,
                    "drill": false,
                    "assembly_layers": false,
                    "units": "mm",
                }
            }),
        )
        .unwrap();
    assert_eq!(no_drill["fabrication"]["drill_chart"], json!({"rows": []}));
}
