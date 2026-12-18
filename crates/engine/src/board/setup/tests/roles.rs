//! Drawing purposes and roles use the ordinary board and library codecs.
use super::*;
use crate::board::{definition, layer_role::LayerRole, user_artwork};

#[test]
fn sided_layer_roles_round_trip_and_unknown_purposes_are_reported() {
    let mut s = session(2);
    let original = saved_board(&s);
    let mut candidate = s.project().unwrap().board_setup().unwrap().clone();
    for purpose in [LayerPurpose::Assembly, LayerPurpose::Body3d] {
        assert!(candidate.with_added_technical_layer("Missing side".into(), purpose, None).is_err());
        for side in [Side::Front, Side::Back] {
            candidate = candidate.with_added_technical_layer(format!("{side:?} {purpose:?}"), purpose, Some(side)).unwrap();
        }
    }
    let mut edit = json!(candidate);
    layer(&mut edit, "Front fabrication")["role"] = json!("fabrication_notes");
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":edit}));
    let documents = saved_board(&s);
    let reopened = persistence::decode_documents(&documents).unwrap();
    assert_eq!(reopened.board_setup(), s.project().unwrap().board_setup());
    let path = persistence::test_board_path(&documents);
    let mut unknown = documents.clone();
    let text = String::from_utf8(documents[&path].clone()).unwrap();
    assert_eq!(text.matches("\"assembly\"").count(), 2);
    assert_eq!(text.matches("\"body_3d\"").count(), 2);
    unknown.insert(path, text.replace("\"assembly\"", "\"Vendor-Assembly.v2\"").replace("\"fabrication_notes\"", "\"vendor_notes\"").into_bytes());
    let reopened = persistence::decode_documents(&unknown).unwrap();
    let setup = reopened.board_setup().unwrap();
    for side in [Side::Front, Side::Back] {
        let name = format!("{side:?} Assembly");
        let saved = setup.layers().iter().find(|l| l.name == name).unwrap();
        assert_eq!(saved.purpose, LayerPurpose::User);
        assert_eq!(saved.side, Some(side));
        assert_eq!(saved.unknown_purpose.as_deref(), Some("Vendor-Assembly.v2"));
        assert!(setup.layer_warnings().iter().any(|w| w.contains(&name) && w.contains("Vendor-Assembly.v2")));
    }
    assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), unknown);
    let mut opened = Session::default();
    opened.open_snapshot(reopened);
    let warnings = opened.inspect()["project"]["board"]["layer_warnings"].clone();
    assert_eq!(warnings.as_array().unwrap().len(), 3);
    assert!(warnings.to_string().contains("vendor_notes"));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(saved_board(&s), original);
}

#[test]
fn footprint_layer_roles_require_their_format_and_keep_unknown_tokens() {
    let mut footprint = (*definition::basic_components("resistor-0603").unwrap()).clone();
    for token in LayerRole::known_tokens().chain(["vendor_glue_2"]) {
        footprint.user_layers.push(user_artwork::Layer {
            id: token.replace('_', "-"),
            name: token.into(),
            visibility: user_artwork::Visibility::Board,
            role: Some(LayerRole::parse(token).unwrap()),
        });
    }
    assert!(definition::write_saved(&footprint).is_err());
    footprint.format = definition::ROLE_FORMAT.into();
    let bytes = definition::write_saved(&footprint).unwrap();
    let read = definition::read_saved(&bytes).unwrap();
    assert_eq!(read.user_layers, footprint.user_layers);
    assert_eq!(definition::write_saved(&read).unwrap(), bytes);
    assert_eq!(crate::board::layer_role::unknown(read.user_layers.iter().map(|layer| layer.role.as_ref())), ["vendor_glue_2"]);
}

#[test]
fn technical_layer_roles_keep_both_local_sides() {
    use crate::board::user_artwork::{Artwork, LayerRef, LocalSide, TechnicalPurpose};
    use crate::library_graphics::{Fill, Geometry, Graphic};
    use crate::schematic::Point;
    let mut footprint = (*definition::basic_components("resistor-0402").unwrap()).clone();
    for purpose in [TechnicalPurpose::Assembly, TechnicalPurpose::Body3d, TechnicalPurpose::Courtyard] {
        for side in [LocalSide::Mounting, LocalSide::Opposite] {
            footprint.layer_artwork.push(Artwork::Shape {
                layer: LayerRef::Technical { purpose, side },
                shape: Graphic {
                    geometry: Geometry::Line { from: Point { x_nm: 0, y_nm: 0 }, to: Point { x_nm: 1_000_000, y_nm: 0 } },
                    stroke_nm: 100_000,
                    fill: Fill::None,
                },
            });
        }
    }
    assert!(definition::write_saved(&footprint).is_err());
    footprint.format = definition::ROLE_FORMAT.into();
    let bytes = definition::write_saved(&footprint).unwrap();
    assert_eq!(*definition::read_saved(&bytes).unwrap(), footprint);
}
