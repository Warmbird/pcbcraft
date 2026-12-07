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
                (stroke.width - HATCH_STROKE_WIDTH).abs() < 0.05
                    && color.is_none_or(|c| stroke.color == c)
                    && region.contains(points[0])
                    && region.contains(points[1])
            }
            _ => false,
        })
        .count()
}

fn painted_segment_color(h: &Harness<'_, PcbApp>, a: egui::Pos2, b: egui::Pos2) -> Option<egui::Color32> {
    h.output().shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::LineSegment { points, stroke }
            if (points[0].distance(a) < 0.5 && points[1].distance(b) < 0.5)
                || (points[0].distance(b) < 0.5 && points[1].distance(a) < 0.5) =>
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
    h.set_size(egui::vec2(1400., 900.));
    assert!(!h.state().preferences.hatch_unconfirmed_previews, "must default to off");

    click(&mut h, "Preferences");
    for keyword in ["preview", "hatch", "placed", "routing", "drawing", "appearance"] {
        let search = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings");
        search.click();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.run();
        h.key_press(Key::Backspace);
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings").type_text(keyword);
        h.run();
        assert!(
            h.query_by_label("Distinguish unconfirmed previews (hatched)").is_some(),
            "keyword {keyword:?} should find the hatched-preview preference"
        );
    }

    click(&mut h, "Distinguish unconfirmed previews (hatched)");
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

    let copper = pcbcraft_chrome::Tokens::get().board_front;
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
    assert_eq!(
        hatch_strokes_in(&h, egui::Rect::from_two_pos(sec1_a, sec1_b).expand(12.0), Some(copper)) > 0,
        true,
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
    click(&mut h, "Activate layer Board Outline");
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    // Standalone via preview (V).
    h.key_press(Key::V);
    h.run();
    let via_pt = board_at(&h, Point { x_nm: 0, y_nm: 0 });
    h.hover_at(via_pt);
    h.run();
    let via_box = egui::Rect::from_center_size(via_pt, egui::vec2(30.0, 30.0));
    let through = pcbcraft_chrome::Tokens::get().board_through;
    assert_eq!(hatch_strokes_in(&h, via_box, Some(through)), 0, "OFF: standalone via preview must not hatch");
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, via_box, Some(through)) >= 1, "ON: standalone via preview must render hatched");

    // Switch back to drawing lines on Board Outline.
    h.key_press(Key::Escape);
    h.run();
    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    click(&mut h, "Draw");
    click(&mut h, "Draw lines on active layer");
    let v1 = board_at(&h, Point { x_nm: -5_080_000, y_nm: 0 });
    let v2 = board_at(&h, Point { x_nm: 0, y_nm: 0 });
    let v3 = board_at(&h, Point { x_nm: 5_080_000, y_nm: 0 });
    click_canvas_at(&mut h, v1);
    click_canvas_at(&mut h, v2);
    h.hover_at(v3);
    h.run();

    let fixed_box = egui::Rect::from_two_pos(v1, v2).expand(8.0);
    let tail_box = egui::Rect::from_two_pos(v2, v3).expand(8.0);
    assert_eq!(hatch_strokes_in(&h, tail_box, None), 0, "OFF: drawing preview must not hatch");

    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    // Fixed leg [v1, v2] has zero hatch strokes strictly inside its interior; unconfirmed leg [v2, v3] is hatched.
    let fixed_interior = egui::Rect::from_two_pos(v1 + egui::vec2(8.0, -8.0), v2 + egui::vec2(-8.0, 8.0));
    let tail_interior = egui::Rect::from_two_pos(v2 + egui::vec2(8.0, -8.0), v3 + egui::vec2(-8.0, 8.0));
    assert_eq!(hatch_strokes_in(&h, fixed_interior, None), 0, "ON: already-fixed drawing leg stays solid");
    assert!(hatch_strokes_in(&h, tail_interior, None) >= 2, "ON: unconfirmed drawing leg renders hatched");
    let _ = fixed_box;
}

/// Schematic wire routing keeps already-fixed corners solid and hatches the unconfirmed tail;
/// schematic symbol placement preview hatches when enabled while placed symbols remain solid.
#[test]
fn schematic_wire_and_symbol_placement_preview_hatch_only_unconfirmed_when_enabled() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({}));
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_SYMBOL,
        &json!({"definition":"resistor","x_nm":-15_240_000,"y_nm":0,"expected_revision":revision}),
    );
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    let schem_at = |h: &Harness<'_, PcbApp>, point: Point| {
        h.state().views.active.camera.screen(point, h.get_by_label("Schematic canvas").rect())
    };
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

    // Cancel wire, enter symbol placement preview (GND via Capture -> Ground or PlaceSymbol tool).
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    click(&mut h, "Capture");
    click(&mut h, "Ground");
    let place_pos = schem_at(&h, Point { x_nm: 5_080_000, y_nm: 5_080_000 });
    h.hover_at(place_pos);
    h.run();
    let preview_box = egui::Rect::from_center_size(place_pos, egui::vec2(80.0, 80.0));
    assert!(hatch_strokes_in(&h, preview_box, None) >= 1, "ON: unconfirmed symbol placement preview renders hatched");
    assert_eq!(hatch_strokes_in(&h, placed_box, None), 0, "ON: already-placed symbol still stays solid");

    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    h.run();
    assert_eq!(hatch_strokes_in(&h, preview_box, None), 0, "OFF: symbol placement preview must not hatch");
}

/// Footprint and Symbol editors hatch unconfirmed pad/pin placement previews when the
/// preference is enabled while already-committed primitives stay solid.
#[test]
fn footprint_and_symbol_editor_previews_hatch_when_enabled() {
    use pcbcraft_engine::authoring::Kind;
    for kind in [Kind::Footprint, Kind::Symbol] {
        let mut h = harness();
        h.set_size(egui::vec2(1400., 900.));
        h.state_mut().new_library_item(kind);
        h.run();
        let area = h.get_by_label("Library canvas").rect();
        let first = area.center() + egui::vec2(-120.0, 0.0);
        let second = area.center() + egui::vec2(120.0, 0.0);
        // Hover canvas and press P to arm Pad (Footprint) or Pin (Symbol) placement.
        h.hover_at(first);
        h.run();
        h.key_press(Key::P);
        h.run();
        // Commit the first pad/pin.
        click_canvas_at(&mut h, first);
        // Move to second position to preview the next unconfirmed pad/pin.
        h.hover_at(second);
        h.run();

        let committed_box = egui::Rect::from_center_size(first, egui::vec2(80.0, 80.0));
        let preview_box = egui::Rect::from_center_size(second, egui::vec2(80.0, 80.0));
        assert_eq!(hatch_strokes_in(&h, preview_box, None), 0, "{kind:?} OFF: preview must not hatch");

        h.state_mut().preferences.hatch_unconfirmed_previews = true;
        h.run();
        assert_eq!(hatch_strokes_in(&h, committed_box, None), 0, "{kind:?} ON: committed primitive must remain solid");
        assert!(hatch_strokes_in(&h, preview_box, None) >= 1, "{kind:?} ON: unconfirmed placement preview must render hatched");
    }
}

