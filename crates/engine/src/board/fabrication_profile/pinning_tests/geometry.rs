//! A portable profile can impose bounds which no preferred size or supported geometry can meet.
use super::*;
use crate::{
    design_rules::{CREATE, INSPECT, Mode},
    net_classes::{Property, Property::*},
};

fn pinned_board(constraints: Value) -> (Session, Uuid) {
    let (mut session, board) = project_with_board();
    let id = Uuid::from_u128(0xfab8);
    let mut profile = sample_profile_json(id, 1, "Geometry", 150_000);
    profile["constraints"] = constraints;
    set_profile(&mut session, id, profile).unwrap();
    pin_profile(&mut session, board, json!({"profile":id,"revision":1})).unwrap();
    (session, board)
}

fn add_rule(session: &mut Session, property: Property, value_nm: i64) {
    let kind = property.as_str();
    let definition = json!({"name":kind,"kind":kind,"scope":{},"value_nm":value_nm,"priority":0,"enabled":{"live":true,"full":true}});
    session.apply(CREATE, &json!({"expected_revision":session.revision(),"definition":definition})).unwrap();
}

#[test]
fn preferred_diameter_must_fit_the_minimum_drill_even_when_the_default_drill_is_smaller() {
    for (minimum, expected) in [(450_000, None), (400_000, Some(600_000))] {
        for scoped in [false, true] {
            let (mut session, board) = pinned_board(json!({"holes":{"min_finished_plated_hole_nm":minimum}}));
            if scoped {
                add_rule(&mut session, PreferredViaDiameterNm, 600_000);
            }
            let before = state(&session);
            let project = session.project().unwrap();
            let classes = project.resolve_net_classes(&[], project.board_target()).unwrap();
            assert_eq!(classes.values[&PreferredViaDiameterNm], expected);
            assert_eq!(classes.values[&PreferredViaDrillNm], None);
            assert_eq!(classes.values[&MinViaDrillNm], Some(minimum));
            let operands = [PreferredViaDiameterNm, MinViaDrillNm, MinAnnularRingNm];
            assert_eq!(classes.conflicts.iter().any(|c| c.properties == operands), expected.is_none());
            for (mode, name) in [(Mode::Live, "live"), (Mode::Full, "full")] {
                let project = session.project().unwrap();
                let diameter = project.resolve_design_limit(board, None, PreferredViaDiameterNm, mode).unwrap();
                assert_eq!(diameter.value_nm, expected);
                assert_eq!(diameter.resolution.contributors.len(), usize::from(scoped));
                assert_eq!(diameter.resolution.winner.is_some(), scoped && expected.is_some());
                assert_eq!(project.resolve_design_limit(board, None, PreferredViaDrillNm, mode).unwrap().value_nm, None);
                assert_eq!(project.resolve_design_limit(board, None, MinViaDrillNm, mode).unwrap().value_nm, Some(minimum));
                let query = json!({"resolve":{"board":board,"kind":"preferred_via_diameter_nm","mode":name}});
                let result = session.execute(INSPECT, &query).unwrap();
                assert_eq!(result["winner"].is_object(), scoped && expected.is_some());
                assert_eq!(result["conflicts"].as_array().unwrap().len(), usize::from(expected.is_none()));
                if expected.is_none() {
                    assert_eq!(result["conflicts"][0]["properties"], json!(operands));
                }
            }
            assert_unchanged(&session, &before);
        }
    }
}

#[test]
fn preferred_drill_must_fit_the_maximum_diameter_even_when_the_default_diameter_is_larger() {
    for (maximum, expected) in [(539_999, None), (540_000, Some(300_000))] {
        let (mut session, board) = pinned_board(json!({"holes":{"min_annular_ring_nm":120_000}}));
        add_rule(&mut session, MaxViaDiameterNm, maximum);
        add_rule(&mut session, PreferredViaDrillNm, 300_000);
        let class = json!({"name":"Small vias","rules":{"max_via_diameter_nm":maximum},"expected_revision":session.revision()});
        session.apply(crate::net_classes::CREATE, &class).unwrap();
        let project = session.project().unwrap();
        let id = project.net_classes().definitions[0].id;
        let classes = project.resolve_net_classes(&[id], project.board_target()).unwrap();
        assert_eq!(classes.values[&PreferredViaDiameterNm], None);
        assert_eq!(classes.values[&PreferredViaDrillNm], expected);
        for mode in [Mode::Live, Mode::Full] {
            let drill = project.resolve_design_limit(board, None, PreferredViaDrillNm, mode).unwrap();
            assert_eq!(drill.value_nm, expected);
            assert_eq!(drill.resolution.contributors.len(), if expected.is_none() { 2 } else { 1 });
            assert_eq!(project.resolve_design_limit(board, None, MaxViaDiameterNm, mode).unwrap().value_nm, Some(maximum));
            assert_eq!(project.resolve_design_limit(board, None, PreferredViaDiameterNm, mode).unwrap().value_nm, None);
        }
    }
}

#[test]
fn track_floor_must_fit_supported_geometry_before_it_can_win() {
    let maximum = MinTrackWidthNm.range().1;
    assert_eq!(maximum, 10_000_000);
    for width in [maximum, maximum + 1] {
        for scoped in [false, true] {
            let (mut session, board) = pinned_board(json!({"copper":{"min_trace_width_nm":width}}));
            if scoped {
                add_rule(&mut session, MinTrackWidthNm, 150_000);
            }
            let before = state(&session);
            let valid = width == maximum;
            let project = session.project().unwrap();
            let classes = project.resolve_net_classes(&[], project.board_target()).unwrap();
            // Class reports retain contradictory hard values for inspection, not for routing.
            assert_eq!(classes.values[&MinTrackWidthNm], Some(width));
            assert_eq!(classes.conflicts.iter().any(|c| c.properties == [MinTrackWidthNm]), !valid);
            let check = session.check_design(&json!({}));
            if valid {
                assert_eq!(check.unwrap()["rules"]["min_track_width_nm"], width);
            } else {
                assert!(matches!(check, Err(CommandError::InvalidParams(message)) if message.contains("Minimum track width")));
            }
            for (mode, name) in [(Mode::Live, "live"), (Mode::Full, "full")] {
                let limit = session.project().unwrap().resolve_design_limit(board, None, MinTrackWidthNm, mode).unwrap();
                assert_eq!(limit.value_nm, valid.then_some(width));
                assert_eq!(limit.profile.is_some(), valid);
                assert_eq!(limit.resolution.contributors.len(), usize::from(scoped));
                let query = json!({"resolve":{"board":board,"kind":"min_track_width_nm","mode":name}});
                let result = session.execute(INSPECT, &query).unwrap();
                assert_eq!(result["winner"].is_object(), valid && scoped);
                if valid {
                    assert_eq!(result["effective"]["value_nm"], width);
                    assert_eq!(result["conflicts"], json!([]));
                } else {
                    assert!(result.get("effective").is_none());
                    assert_eq!(result["conflicts"][0]["properties"], json!(["min_track_width_nm"]));
                }
            }
            assert_unchanged(&session, &before);
        }
    }
}
