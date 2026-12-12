//! End-to-end verification of the optional hatched unconfirmed preview style across
//! Preferences, PCB Layout (track routing, drawings, vias), Schematic Editor (wires, symbols),
//! and Library Editors.

use super::*;
use pcbcraft_chrome::preview_style::HATCH_STROKE_WIDTH;
use pcbcraft_engine::schematic::Point;
use std::collections::BTreeMap;

#[derive(Default)]
struct MemoryStorage(BTreeMap<String, String>);

impl eframe::Storage for MemoryStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }
    fn remove_string(&mut self, key: &str) {
        self.0.remove(key);
    }
    fn flush(&mut self) {}
}

fn hatch_strokes_in(h: &Harness<'_, PcbApp>, region: egui::Rect, color: Option<egui::Color32>) -> usize {
    h.output()
        .shapes
        .iter()
        .filter(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, stroke } => {
                let midpoint = points[0].lerp(points[1], 0.5);
                (stroke.width - HATCH_STROKE_WIDTH).abs() < 0.05 && color.is_none_or(|c| stroke.color == c) && region.contains(midpoint)
            }
            _ => false,
        })
        .count()
}

fn painted_segment_color(h: &Harness<'_, PcbApp>, a: egui::Pos2, b: egui::Pos2) -> Option<egui::Color32> {
    h.output().shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::LineSegment { points, stroke }
            if (points[0].distance(a) < 0.5 && points[1].distance(b) < 0.5) || (points[0].distance(b) < 0.5 && points[1].distance(a) < 0.5) =>
        {
            Some(stroke.color)
        }
        _ => None,
    })
}

/// The hatched-preview preference defaults to off, is searchable in Preferences → Appearance
/// by all documented keywords, toggles via the checkbox, and persists through `eframe::Storage`.
#[test]
fn preference_defaults_off_persists_in_storage_and_is_searchable_in_appearance() {
    let mut h = harness();
    assert!(!h.state().preferences.hatch_unconfirmed_previews, "must default to off");

    click(&mut h, "Preferences");
    // Search "hatch" last so the checkbox row sits alone at the top of the scroll area when clicked.
    for keyword in ["appearance", "preview", "placed", "routing", "drawing", "hatch"] {
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings").click();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings").type_text(keyword);
        h.run();
        h.run();
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::CheckBox, "Distinguish unconfirmed previews (hatched)").is_some(),
            "keyword {keyword:?} should find the hatched-preview preference"
        );
    }

    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Distinguish unconfirmed previews (hatched)").click();
    h.run();
    assert!(h.state().preferences.hatch_unconfirmed_previews);
    click(&mut h, "OK");

    let mut storage = MemoryStorage::default();
    eframe::App::save(h.state_mut(), &mut storage);
    let raw = eframe::Storage::get_string(&storage, PREFERENCES_KEY).expect("preferences saved to storage");
    let restored = crate::preferences::Preferences::parse(&raw);
    assert!(restored.hatch_unconfirmed_previews, "saved preference must persist across save/load");
}

fn routable_board<'a>() -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click(&mut h, "Activate layer Top");
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 4_000_000, y_nm: -5_080_000 });
    h.run();
    h
}

fn board_at(h: &Harness<'_, PcbApp>, point: Point) -> egui::Pos2 {
    h.state().views.active.camera.screen(point, h.get_by_label("PCB canvas").rect())
}

/// PCB track routing verifies OFF unchanged behavior and ON three-state separation:
/// already-fixed segment = Solid, Shift active section 1 = CommitHatched, Shift tail = DeferredDimmed.
#[test]
fn pcb_track_routing_three_states_off_vs_on() {
    let mut h = routable_board();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":4_000_000,"y_nm":-5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    let via = h.state().session.project().unwrap().boards().next().unwrap().vias()[0].id;
    let revision = h.state().session.revision();
    let target = h.state().session.project().unwrap().board_target().unwrap().board;
    h.state_mut()
        .run(pcbcraft_engine::board::track::SET_COPPER_LOCKED, &json!({"board":target,"vias":[via],"locked":true,"expected_revision":revision}));
    h.run();

    let copper = pcbcraft_chrome::canvas_scheme::active().copper_front;
    let legacy_preview = pcbcraft_chrome::board::copper_emphasis(copper, Some(true));
    let dim_track = legacy_preview.gamma_multiply(pcbcraft_chrome::board::DEFERRED_PREVIEW_OPACITY);

    // Start routing at p0, place one fixed leg to p1 (before the blocking via), then hover past the via.
    let p0 = Point { x_nm: -2_540_000, y_nm: -5_080_000 };
    let p1 = Point { x_nm: 1_270_000, y_nm: -5_080_000 };
    let goal = Point { x_nm: 7_620_000, y_nm: -5_080_000 };
    h.key_press(Key::X);
    h.run();
    let p0_screen = board_at(&h, p0);
    h.hover_at(p0_screen);
    h.run();
    click_canvas_at(&mut h, p0_screen);
    let p1_screen = board_at(&h, p1);
    h.hover_at(p1_screen);
    h.run_steps(60);
    click_canvas_at(&mut h, p1_screen);
    h.hover_at(board_at(&h, goal));
    h.run_steps(200);

    let preview = h.state().views.active.board.tracks.preview_route_points().expect("multi-section preview around via");
    assert!(preview.len() >= 5, "expected fixed leg + at least 3 previewed legs, got {preview:?}");
    let fixed_a = board_at(&h, preview[0]);
    let fixed_b = board_at(&h, preview[1]);
    let sec1_a = board_at(&h, preview[1]);
    let sec1_b = board_at(&h, preview[2]);
    let tail_a = board_at(&h, preview[2]);
    let tail_b = board_at(&h, preview[3]);

    // Hold Shift via hovering the Place next section button (same dim_tail trigger) or Shift modifier.
    let btn = h.get_by_label("Place next section").rect().center();
    h.hover_at(btn);
    h.run();

    // 1. Preference OFF (default): legacy rendering unchanged (solid preview color on fixed + sec1, dimmed tail, no hatches).
    assert!(!h.state().preferences.hatch_unconfirmed_previews);
    assert_eq!(painted_segment_color(&h, fixed_a, fixed_b), Some(legacy_preview));
    assert_eq!(painted_segment_color(&h, sec1_a, sec1_b), Some(legacy_preview));
    assert_eq!(painted_segment_color(&h, tail_a, tail_b), Some(dim_track));
    assert_eq!(hatch_strokes_in(&h, egui::Rect::from_two_pos(sec1_a, sec1_b).expand(12.0), Some(copper)), 0);

    // 2. Preference ON: fixed = Solid (placed copper color), sec1 = CommitHatched, tail = DeferredDimmed unhatched.
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert_eq!(painted_segment_color(&h, fixed_a, fixed_b), Some(copper), "fixed segment renders solid in placed copper color");
    assert!(
        hatch_strokes_in(&h, egui::Rect::from_two_pos(sec1_a, sec1_b).expand(12.0), Some(copper)) > 0,
        "click-to-commit section 1 must render hatched"
    );
    assert_eq!(painted_segment_color(&h, sec1_a, sec1_b), None, "hatched section 1 must not paint a solid full-width track line");
    assert_eq!(painted_segment_color(&h, tail_a, tail_b), Some(dim_track), "deferred tail stays dimmed unhatched");
}

/// PCB drawing multi-vertex polyline keeps already-fixed segments solid while hatching only the
/// unconfirmed cursor leg, and standalone via placement preview hatches when enabled.
#[test]
fn pcb_drawing_and_via_preview_hatch_only_unconfirmed_when_enabled() {
    let mut h = routable_board();
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    // Standalone via preview armed from the ribbon while on Top copper.
    click(&mut h, "Place vias");
    assert!(h.state().views.active.board.tracks.via_tool, "Place vias should arm standalone via tool");
    let via_pt = board_at(&h, Point { x_nm: 0, y_nm: 0 });
    h.hover_at(via_pt);
    h.run();
    let via_box = egui::Rect::from_center_size(via_pt, egui::vec2(30.0, 30.0));
    let through = pcbcraft_chrome::canvas_scheme::active().via;
    assert_eq!(hatch_strokes_in(&h, via_box, Some(through)), 0, "OFF: standalone via preview must not hatch");
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, via_box, Some(through)) >= 1, "ON: standalone via preview must render hatched");

    // Exit via tool, switch to Board Outline, and draw a multi-vertex polyline.
    h.key_press(Key::Escape);
    h.run();
    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    click(&mut h, "Activate layer Board Outline");
    click(&mut h, "Draw");
    click(&mut h, "Draw lines on active layer");
    let v1 = board_at(&h, Point { x_nm: -5_080_000, y_nm: 0 });
    let v2 = board_at(&h, Point { x_nm: 0, y_nm: 0 });
    let v3 = board_at(&h, Point { x_nm: 5_080_000, y_nm: 0 });
    click_canvas_at(&mut h, v1);
    click_canvas_at(&mut h, v2);
    h.hover_at(v3);
    h.run();

    let tail_box = egui::Rect::from_two_pos(v2, v3).expand(8.0);
    assert_eq!(hatch_strokes_in(&h, tail_box, None), 0, "OFF: drawing preview must not hatch");

    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    // Fixed leg [v1, v2] has zero hatch strokes strictly inside its interior; unconfirmed leg [v2, v3] is hatched.
    let fixed_interior = egui::Rect::from_two_pos(v1 + egui::vec2(8.0, -8.0), v2 + egui::vec2(-8.0, 8.0));
    let tail_interior = egui::Rect::from_two_pos(v2 + egui::vec2(8.0, -8.0), v3 + egui::vec2(-8.0, 8.0));
    assert_eq!(hatch_strokes_in(&h, fixed_interior, None), 0, "ON: already-fixed drawing leg stays solid");
    assert!(hatch_strokes_in(&h, tail_interior, None) >= 2, "ON: unconfirmed drawing leg renders hatched");
}

/// With the preference OFF (default), moving/editing a stroked board drawing keeps the exact
/// legacy selection accent color without lightening it to a preview emphasis color; when ON,
/// the moved drawing preview renders hatched in its layer color.
#[test]
fn pcb_drawing_edit_move_preserves_legacy_color_when_off_and_hatches_when_on() {
    let mut h = routable_board();
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    let silk_layer = h
        .state()
        .session
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Silkscreen)
        .expect("silkscreen layer")
        .id
        .to_string();
    h.state_mut().views.active.board.set_layer(&silk_layer, true, None);
    h.run();

    click(&mut h, "Draw");
    click(&mut h, "Draw rectangle on active layer");
    let a = board_at(&h, Point { x_nm: -4_000_000, y_nm: -4_000_000 });
    let b = board_at(&h, Point { x_nm: 4_000_000, y_nm: 4_000_000 });
    click_canvas_at(&mut h, a);
    click_canvas_at(&mut h, b);
    h.key_press(Key::Escape);
    h.run();

    let drawing = &h.state().session.project().unwrap().boards().next().unwrap().drawings()[0];
    assert!(drawing.stroke_nm.is_some(), "silkscreen rectangle must be a stroked drawing");

    let canvas = h.get_by_label("PCB canvas").rect();
    let accent = pcbcraft_chrome::canvas_scheme::active().selection;
    let lightened_accent = pcbcraft_chrome::board::copper_emphasis(accent, Some(true));
    assert_ne!(accent, lightened_accent);

    let count_segments_with_color = |h: &Harness<'_, PcbApp>, color: egui::Color32| {
        h.output()
            .shapes
            .iter()
            .filter(|shape| match &shape.shape {
                egui::Shape::LineSegment { points, stroke } => stroke.color == color && canvas.contains(points[0].lerp(points[1], 0.5)),
                _ => false,
            })
            .count()
    };

    // Select the committed drawing (not editing): 4 edges * (halo + core) = 8 accent segments.
    click_canvas_at(&mut h, a);
    let baseline_accent = count_segments_with_color(&h, accent);
    assert_eq!(baseline_accent, 8, "selected stroked rectangle paints halo and core in accent");
    assert_eq!(count_segments_with_color(&h, lightened_accent), 0);

    // Start M move preview while preference is OFF (default).
    assert!(!h.state().preferences.hatch_unconfirmed_previews);
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.drawing.source().is_some(), "M move edit should be active");
    let destination = board_at(&h, Point { x_nm: -2_000_000, y_nm: -2_000_000 });
    h.hover_at(destination);
    h.run();

    assert_eq!(count_segments_with_color(&h, accent), baseline_accent, "OFF: moved stroked drawing must keep the exact legacy accent color");
    assert_eq!(count_segments_with_color(&h, lightened_accent), 0, "OFF: moved stroked drawing must not lighten accent as a preview");
    assert_eq!(hatch_strokes_in(&h, canvas, None), 0, "OFF: moved stroked drawing must not hatch");

    // Turn preference ON: the same moved stroked drawing now renders hatched in its layer color.
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, canvas, None) >= 4, "ON: moved stroked drawing must render hatched");
    assert_eq!(count_segments_with_color(&h, lightened_accent), 0);
}

/// A full-circle board drawing (two antipodal arcs) keeps main's solid selection ring when it
/// is placed, and under a paste preview paints exactly that ring with the preference OFF and a
/// hatched ring in its layer color with the preference ON.
#[test]
fn pcb_circle_drawing_paste_preview_hatches_only_when_enabled() {
    let mut h = routable_board();
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();
    let silk_layer = h
        .state()
        .session
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Silkscreen)
        .expect("silkscreen layer")
        .id;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_DRAWING,
        &json!({
            "layer":silk_layer,
            "points":[{"x_nm":-3_000_000,"y_nm":0},{"x_nm":3_000_000,"y_nm":0}],
            "arcs":[
                {"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"},
                {"edge":1,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"}
            ],
            "closed":true,
            "stroke_nm":150_000,
            "expected_revision":revision
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let circle = h.state().session.project().unwrap().boards().next().unwrap().drawings()[0].clone();
    assert!(pcbcraft_engine::board::circular_guide::drawing_geometry(&circle).is_some(), "the drawing is a full circle");

    let canvas = h.get_by_label("PCB canvas").rect();
    let accent = pcbcraft_chrome::canvas_scheme::active().selection;
    let accent_rings = |h: &Harness<'_, PcbApp>| {
        h.output()
            .shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, egui::Shape::Circle(ring) if ring.stroke.color == accent && ring.radius > 20.))
            .count()
    };

    // Placed and selected, preference ON: main's solid accent ring, no hatch.
    h.state_mut().select_board_items(pcbcraft_engine::board::clipboard::BoardSelection {
        drawings: std::collections::BTreeSet::from([circle.id]),
        ..Default::default()
    });
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert_eq!(hatch_strokes_in(&h, canvas, None), 0, "ON: a placed circle stays solid");
    assert!(accent_rings(&h) >= 1, "ON: a placed selected circle keeps its accent ring");

    // Paste preview with the preference OFF: main's accent ring, no hatch.
    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    // A graphic-only fragment needs no paste options: Duplicate arms the placement at once.
    h.state_mut().duplicate_board_clipboard();
    h.run();
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.clipboard.active(), "the paste preview is armed");
    h.hover_at(board_at(&h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }));
    h.run();
    let off_rings = accent_rings(&h);
    assert!(off_rings >= 1, "OFF: the pasted circle preview keeps main's accent ring");
    assert_eq!(hatch_strokes_in(&h, canvas, None), 0, "OFF: the pasted circle preview must not hatch");

    // The same preview with the preference ON: hatched in its layer color, one accent ring fewer.
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, canvas, None) >= 4, "ON: the pasted circle preview renders hatched");
    assert!(accent_rings(&h) < off_rings, "ON: the pasted circle preview no longer paints the solid accent ring");
}

/// Schematic wire routing keeps already-fixed corners solid and hatches the unconfirmed tail;
/// schematic symbol placement preview hatches when enabled while placed symbols remain solid.
#[test]
fn schematic_wire_and_symbol_placement_preview_hatch_only_unconfirmed_when_enabled() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({}));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":-15_240_000,"y_nm":0,"expected_revision":revision}));
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    let schem_at = |h: &Harness<'_, PcbApp>, point: Point| h.state().views.active.camera.screen(point, h.get_by_label("Schematic canvas").rect());
    let placed_box = egui::Rect::from_center_size(schem_at(&h, Point { x_nm: -15_240_000, y_nm: 0 }), egui::vec2(80.0, 80.0));

    // Start a multi-vertex wire: click start a, click corner b, hover c.
    h.key_press(Key::W);
    h.run();
    let a = schem_at(&h, Point { x_nm: 0, y_nm: 0 });
    let b = schem_at(&h, Point { x_nm: 5_080_000, y_nm: 0 });
    let c = schem_at(&h, Point { x_nm: 10_160_000, y_nm: 0 });
    click_canvas_at(&mut h, a);
    click_canvas_at(&mut h, b);
    h.hover_at(c);
    h.run();

    let fixed_interior = egui::Rect::from_two_pos(a + egui::vec2(6.0, -8.0), b + egui::vec2(-6.0, 8.0));
    let tail_interior = egui::Rect::from_two_pos(b + egui::vec2(6.0, -8.0), c + egui::vec2(-6.0, 8.0));
    assert_eq!(hatch_strokes_in(&h, tail_interior, None), 0, "OFF: schematic wire preview must not hatch");

    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert_eq!(hatch_strokes_in(&h, fixed_interior, None), 0, "ON: fixed schematic wire segment stays solid");
    assert!(hatch_strokes_in(&h, tail_interior, None) >= 2, "ON: unconfirmed schematic wire tail renders hatched");
    assert_eq!(hatch_strokes_in(&h, placed_box, None), 0, "ON: already-placed symbol stays solid");

    // Cancel wire, enter symbol placement preview (Resistor via Add symbol).
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    click(&mut h, "Add symbol (A)");
    select_symbol(&mut h, "Resistor");
    let place_pos = schem_at(&h, Point { x_nm: 5_080_000, y_nm: 5_080_000 });
    h.hover_at(place_pos);
    h.run();
    let preview_box = egui::Rect::from_center_size(place_pos, egui::vec2(120.0, 120.0));
    assert!(hatch_strokes_in(&h, preview_box, None) >= 1, "ON: unconfirmed symbol placement preview renders hatched");
    assert_eq!(hatch_strokes_in(&h, placed_box, None), 0, "ON: already-placed symbol still stays solid");

    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    h.run();
    assert_eq!(hatch_strokes_in(&h, preview_box, None), 0, "OFF: symbol placement preview must not hatch");
}

/// Footprint and Symbol editors hatch unconfirmed pad/pin and native text (`Place::Text` /
/// `Geometry::Text`) placement previews when the preference is enabled while already-committed
/// primitives stay solid.
#[test]
fn footprint_and_symbol_editor_previews_hatch_when_enabled() {
    use pcbcraft_engine::authoring::Kind;
    for (kind, tool_label) in [(Kind::Footprint, "Pad"), (Kind::Symbol, "Pin"), (Kind::Footprint, "Text"), (Kind::Symbol, "Text")] {
        let mut h = harness();
        h.set_size(egui::vec2(1600., 900.));
        h.run();
        h.state_mut().new_library_item(kind);
        h.run();
        click(&mut h, tool_label);
        let area = h.get_by_label("Library canvas").rect();
        let first = area.center() + egui::vec2(-180.0, 0.0);
        let second = area.center() + egui::vec2(180.0, 0.0);
        // Commit the first primitive.
        same_frame_click(&mut h, first);
        // Move to second position to preview the next unconfirmed primitive.
        h.hover_at(second);
        h.run();

        let committed_half = egui::Rect::from_min_max(area.left_top(), egui::pos2(area.center().x - 10.0, area.bottom()));
        let preview_half = egui::Rect::from_min_max(egui::pos2(area.center().x + 10.0, area.top()), area.right_bottom());
        assert_eq!(hatch_strokes_in(&h, preview_half, None), 0, "{kind:?} {tool_label} OFF: preview must not hatch");

        h.state_mut().preferences.hatch_unconfirmed_previews = true;
        h.run();
        assert_eq!(hatch_strokes_in(&h, committed_half, None), 0, "{kind:?} {tool_label} ON: committed primitive must remain solid");
        assert!(hatch_strokes_in(&h, preview_half, None) >= 1, "{kind:?} {tool_label} ON: unconfirmed placement preview must render hatched");
    }
}
