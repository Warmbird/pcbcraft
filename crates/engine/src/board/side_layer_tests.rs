//! The technical-layer flip fixture from docs/technical-layers.md: a part with silkscreen,
//! fabrication, courtyard and paste moves to the back of a board that has no back
//! fabrication layer, while the board's own drawings stay on their assigned layers.
use super::{
    definition::GraphicPurpose,
    drc::tests::outline,
    ratsnest::tests::fixture,
    setup::{LayerPurpose, Side},
    track::tests::view,
};
use crate::{ADD_DRAWING, INITIALIZE_BOARD_SETUP, SET_FOOTPRINT_TRANSFORM, Session, persistence::encode_documents};
use serde_json::json;
use std::collections::BTreeSet;
use uuid::Uuid;

/// The resistor fixture on a two-layer board whose setup has every preset technical layer
/// except the back fabrication layer, so that one back counterpart is missing.
fn board_without_back_fabrication() -> Session {
    let mut s = fixture();
    let draft = s.project().unwrap().boards().next().unwrap().setup_draft(2).unwrap();
    let mut setup = serde_json::to_value(&draft).unwrap();
    let layers = setup["layers"].as_array_mut().unwrap();
    let count = layers.len();
    layers.retain(|layer| !(layer["purpose"] == "fabrication" && layer["side"] == "back"));
    assert_eq!(layers.len(), count - 1, "the preset has exactly one back fabrication layer");
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"setup":setup,"resolve_existing_footprints":true,"expected_revision":s.revision()}))
        .unwrap();
    s
}

/// The ID of the setup layer with this purpose on this side.
fn layer(s: &Session, purpose: LayerPurpose, side: Side) -> Uuid {
    view(s).layers().into_iter().find(|layer| layer.purpose == purpose && layer.side == Some(side)).unwrap().id
}

/// One footprint's fixed artwork of one purpose, as a set of points.
fn artwork(s: &Session, id: &str, purpose: GraphicPurpose) -> BTreeSet<(i64, i64)> {
    let footprint = view(s).footprints().find(|footprint| footprint.id == id).unwrap();
    footprint
        .graphics
        .iter()
        .filter(|graphic| graphic.purpose == purpose && !graphic.reference)
        .flat_map(|graphic| graphic.points.iter().map(|point| (point.x_nm, point.y_nm)))
        .collect()
}

/// Flipping to the back is not refused when the board lacks the back fabrication layer. The
/// part's silkscreen, fabrication and courtyard artwork mirror about its origin and move to the
/// back side, and its paste openings move to the bottom paste file. Board drawings on the front
/// fabrication and front silkscreen layers keep their layer IDs and points, and flipping back
/// restores the saved bytes exactly.
#[test]
fn flipping_moves_part_artwork_but_not_board_drawings_when_a_back_layer_is_missing() {
    let mut s = board_without_back_fabrication();
    assert!(!view(&s).layers().iter().any(|layer| layer.purpose == LayerPurpose::Fabrication && layer.side == Some(Side::Back)));
    outline(&mut s);
    let p = |x_nm: i64, y_nm: i64| json!({"x_nm":x_nm,"y_nm":y_nm});
    for purpose in [LayerPurpose::Fabrication, LayerPurpose::Silkscreen] {
        let on = layer(&s, purpose, Side::Front);
        s.apply(
            ADD_DRAWING,
            &json!({"layer":on,"points":[p(-4_000_000,30_000_000),p(4_000_000,30_000_000)],"closed":false,"stroke_nm":150_000,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let drawings = view(&s).drawings();
    let layers = view(&s).layers();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let (id, at, rotation, pads) = {
        let footprint = view(&s).footprints().next().unwrap();
        assert!(footprint.graphics.iter().any(|graphic| graphic.purpose == GraphicPurpose::Silkscreen));
        (footprint.id.clone(), footprint.position, footprint.rotation, footprint.pads.len())
    };
    let mirror = |points: BTreeSet<(i64, i64)>| points.into_iter().map(|(x, y)| (2 * at.x_nm - x, y)).collect::<BTreeSet<_>>();
    let fabrication = artwork(&s, &id, GraphicPurpose::Fabrication);
    let courtyard = artwork(&s, &id, GraphicPurpose::Courtyard);
    assert!(!fabrication.is_empty() && !courtyard.is_empty());

    let to = |side: &str, revision: u64| json!({"footprint":id,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":rotation,"side":side,"expected_revision":revision});
    s.apply(SET_FOOTPRINT_TRANSFORM, &to("back", s.revision())).unwrap();
    {
        let flipped = view(&s).footprints().find(|footprint| footprint.id == id).unwrap();
        assert!(flipped.bottom);
        assert!(flipped.graphics.iter().all(|graphic| graphic.side == Side::Back));
    }
    assert_eq!(artwork(&s, &id, GraphicPurpose::Fabrication), mirror(fabrication), "fabrication artwork mirrors with the part");
    assert_eq!(artwork(&s, &id, GraphicPurpose::Courtyard), mirror(courtyard), "courtyard artwork mirrors with the part");
    let outputs = view(&s).fabrication_outputs().unwrap();
    let file = |suffix: &str| outputs.iter().find(|output| output.name.ends_with(suffix)).unwrap().contents.clone();
    assert_eq!(file("-Paste_Bottom.gbr").matches("D03*").count(), pads, "the part's paste moves to the bottom");
    assert!(file("-Silkscreen_Bottom.gbr").contains("D01*"), "the part's silkscreen moves to the bottom legend");
    assert_eq!(view(&s).drawings(), drawings, "board drawings keep their layers and points");
    assert_eq!(view(&s).layers(), layers, "flipping a part changes no board layer");

    s.apply(SET_FOOTPRINT_TRANSFORM, &to("front", s.revision())).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before, "flipping back restores the saved bytes");
}
