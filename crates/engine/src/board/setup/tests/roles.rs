//! Declared drawing-layer roles on board layers and footprint artwork.

use super::*;
use crate::board::{
    definition::{self, Artwork, FootprintDefinition, GraphicPurpose},
    layer_role::LayerRole,
};
use crate::library_graphics::{Fill, Geometry, Graphic};
use crate::schematic::Point;

/// The board header written for a setup with declared layer roles.
const ROLE_BOARD: &str = "pcbcraft-board/54";
/// The footprint header written for a definition with declared artwork roles.
const ROLE_FOOTPRINT: &str = "pcbcraft-footprint/11";

/// A board and a footprint, each with courtyard and assembly roles, save and load without loss;
/// a file with an unknown role opens, keeps the role byte for byte on the next save, and reports
/// it. Boards and footprints without roles keep their earlier formats.
#[test]
fn board_and_footprint_layer_roles_round_trip_and_unknown_roles_are_reported() {
    // Board: roles are part of one ordinary, undoable setup edit.
    let mut s = session(2);
    saved_board(&s, "pcbcraft-board/2");
    let mut candidate = setup(&s);
    layer(&mut candidate, "Front fabrication")["role"] = json!("assembly");
    layer(&mut candidate, "Front courtyard")["role"] = json!("courtyard");
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    let board = &s.inspect()["project"]["board"];
    let roles: Vec<_> = board["setup"]["layers"].as_array().unwrap().iter().filter_map(|layer| layer["role"].as_str()).collect();
    assert_eq!(roles.len(), 2);
    assert!(roles.contains(&"assembly") && roles.contains(&"courtyard"));
    assert_eq!(board["unknown_layer_roles"], json!([]));
    let documents = saved_board(&s, ROLE_BOARD);
    let reopened = persistence::decode_documents(&documents).unwrap();
    assert_eq!(reopened.board_setup(), s.snapshot().unwrap().board_setup());

    // A role this build does not know is kept and reported, never dropped.
    let unknown = with_header(&documents, "\"assembly\"", "\"vendor_glue_2\"");
    let reopened = persistence::decode_documents(&unknown).unwrap();
    assert_eq!(reopened.board_setup().unwrap().unknown_layer_roles(), vec!["vendor_glue_2".to_owned()]);
    assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), unknown);
    let mut opened = Session::default();
    opened.open_snapshot(reopened);
    assert_eq!(opened.inspect()["project"]["board"]["unknown_layer_roles"], json!(["vendor_glue_2"]));

    // Older board headers cannot carry roles, and the role header requires one.
    refused_because(&with_header(&documents, ROLE_BOARD, "pcbcraft-board/2"), "drawing-layer roles require board format");
    s.apply("edit.undo", &json!({})).unwrap();
    saved_board(&s, "pcbcraft-board/2");

    // Roles never go on copper, and a courtyard layer takes only the courtyard role.
    let mut copper = setup(&s);
    layer(&mut copper, "Top")["role"] = json!("assembly");
    let revision = s.revision();
    reject_because(&mut s, SET_BOARD_SETUP, json!({"setup":copper,"expected_revision":revision}), "cannot have a role");
    let mut courtyard = setup(&s);
    layer(&mut courtyard, "Front courtyard")["role"] = json!("assembly");
    let revision = s.revision();
    reject_because(&mut s, SET_BOARD_SETUP, json!({"setup":courtyard,"expected_revision":revision}), "only have the courtyard role");
    let mut malformed = setup(&s);
    layer(&mut malformed, "Front fabrication")["role"] = json!("Assembly");
    let revision = s.revision();
    reject(&mut s, SET_BOARD_SETUP, json!({"setup":malformed,"expected_revision":revision}));

    // Footprint: courtyard and assembly artwork save in the role format and read back unchanged.
    let mut footprint = (*definition::basic_components("resistor-0603").unwrap()).clone();
    let plain = definition::write_saved(&footprint).unwrap();
    let rectangle = |half| Graphic {
        geometry: Geometry::Rectangle { min: Point { x_nm: -half, y_nm: -half }, max: Point { x_nm: half, y_nm: half } },
        stroke_nm: 100_000,
        fill: Fill::None,
    };
    footprint.artwork.push(Artwork { role: Some(LayerRole::Courtyard), ..Artwork::new(GraphicPurpose::Courtyard, rectangle(1_500_000)) });
    footprint.artwork.push(Artwork { role: Some(LayerRole::Assembly), ..Artwork::new(GraphicPurpose::Fabrication, rectangle(1_000_000)) });
    assert!(footprint.validate().is_err(), "a role needs the role footprint format");
    footprint.format = FootprintDefinition::format_for(!footprint.non_plated_holes.is_empty(), &footprint.pads, &footprint.artwork).into();
    assert_eq!(footprint.format, ROLE_FOOTPRINT);
    let bytes = definition::write_saved(&footprint).unwrap();
    let read = definition::read_saved(&bytes).unwrap();
    assert_eq!(*read, footprint);
    assert_eq!(definition::write_saved(&read).unwrap(), bytes);
    assert!(read.unknown_layer_roles().is_empty());
    assert!(!String::from_utf8(plain).unwrap().contains(ROLE_FOOTPRINT));

    // An unknown artwork role is kept and reported; older footprint headers refuse any role.
    let text = String::from_utf8(bytes).unwrap();
    let unknown = text.replace("\"assembly\"", "\"vendor_glue_2\"");
    let read = definition::read_saved(unknown.as_bytes()).unwrap();
    assert_eq!(read.unknown_layer_roles(), vec!["vendor_glue_2".to_owned()]);
    assert_eq!(definition::write_saved(&read).unwrap(), unknown.as_bytes());
    assert!(definition::read_saved(text.replace(ROLE_FOOTPRINT, "pcbcraft-footprint/1").as_bytes()).is_err());

    // Silkscreen artwork takes no role; fabrication artwork cannot claim the courtyard role.
    for (purpose, role) in [(GraphicPurpose::Silkscreen, LayerRole::Assembly), (GraphicPurpose::Fabrication, LayerRole::Courtyard)] {
        let mut wrong = footprint.clone();
        wrong.artwork.push(Artwork { role: Some(role), ..Artwork::new(purpose, rectangle(500_000)) });
        assert!(wrong.validate().is_err());
    }
}
