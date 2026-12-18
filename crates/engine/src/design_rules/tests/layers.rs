use super::*;
use crate::{INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP};

#[test]
fn layer_edits_follow_the_current_stack_and_round_trip_without_orphaning_selectors() {
    let mut s = board_fixture();
    edit(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4})).unwrap();
    let board = board_id(&s);
    let setup = s.project().unwrap().board_setup().unwrap();
    let ids: Vec<_> = setup.copper_stack().map(|c| c.layer).collect();
    let smaller = setup.with_copper_count(2).unwrap();
    let mut draft = json!(setup);
    let user = Uuid::from_u128(123);
    draft["stackup"]["layer_groups"] = json!([{"id":user,"name":"Returns","layers":[ids[1]]}]);
    draft["stackup"]["strata"][2]["role"] = json!("mixed");
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":draft})).unwrap();
    let query = |layer: Uuid| json!({"resolve":{"board":board,"layer":layer,"kind":"clearance_nm","mode":"full"}});
    let rule = |scope| definition("Gap", "clearance_nm", scope, 200_000);
    let id = create(&mut s, rule(json!({"layer":ids[1]})));
    assert_eq!(reopen(&s), rules(&s));
    assert!(edit(&mut s, SET_BOARD_SETUP, json!({"setup":smaller})).is_err());
    for group in [json!("inner"), json!("plane"), json!("signal"), json!(user)] {
        let scope = json!({"layer_group":group});
        edit(&mut s, UPDATE, json!({"rule":id,"definition":rule(scope.clone())})).unwrap();
        assert_eq!(inspect(&mut s)[0]["scope"], scope);
        assert_eq!(s.execute(INSPECT, &query(ids[1])).unwrap()["winner"]["id"], json!(id));
        assert!(s.execute(INSPECT, &query(ids[0])).unwrap()["winner"].is_null());
        assert_eq!(reopen(&s), rules(&s));
    }
    draft["stackup"]["layer_groups"][0]["layers"] = json!([ids[0]]);
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":draft})).unwrap();
    assert!(s.execute(INSPECT, &query(ids[1])).unwrap()["winner"].is_null());
    assert_eq!(s.execute(INSPECT, &query(ids[0])).unwrap()["winner"]["id"], json!(id));
    draft["stackup"]["layer_groups"] = json!([]);
    assert!(edit(&mut s, SET_BOARD_SETUP, json!({"setup":draft})).is_err());
    assert_eq!(reopen(&s), rules(&s));
}

#[test]
fn nil_layer_is_invalid_before_lookup_for_edits_and_inspection() {
    let mut s = board_fixture();
    let board = board_id(&s);
    let rule = create(&mut s, definition("Gap", "clearance_nm", json!({}), 200_000));
    let revision = s.revision();
    let bad = definition("Gap", "clearance_nm", json!({"layer":Uuid::nil()}), 200_000);
    for (name, params) in [
        (CREATE, json!({"expected_revision":revision,"definition":bad})),
        (UPDATE, json!({"expected_revision":revision,"rule":rule,"definition":bad})),
        (INSPECT, json!({"resolve":{"board":board,"layer":Uuid::nil(),"kind":"clearance_nm","mode":"full"}})),
    ] {
        let command = crate::command(name).unwrap();
        assert!(matches!(crate::check_params(command, &params), Err(CommandError::InvalidParams(_))), "{name}");
        assert!(matches!(s.execute(name, &params), Err(CommandError::InvalidParams(_))), "{name}");
    }
    assert_eq!(s.revision(), revision);
}

#[test]
fn reject_unknown_layers_groups_and_ambiguous_selectors() {
    let mut s = board_fixture();
    edit(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2})).unwrap();
    let board = board_id(&s);
    let layer = s.project().unwrap().board_setup().unwrap().copper_stack().next().unwrap().layer;
    let a = class(&mut s, "A");
    let b = class(&mut s, "B");
    let missing = Uuid::from_u128(123);
    let before = s.revision();
    for scope in [
        json!({"layer":missing}),
        json!({"layer":null}),
        json!({"layer_group":"mixed"}),
        json!({"layer_group":missing}),
        json!({"layer_group":null}),
        json!({"layer_group":{"outer":null}}),
        json!({"layer":layer,"layer_group":"outer"}),
        json!({"class_pair":[a,b],"layer":layer}),
        json!({"class_pair":[a,b],"layer_group":"outer"}),
    ] {
        let draft = definition("Invalid", "clearance_nm", scope, 200_000);
        assert!(edit(&mut s, CREATE, json!({"definition":draft})).is_err());
    }
    let query = json!({"resolve":{"board":board,"layer":missing,"kind":"clearance_nm","mode":"full"}});
    assert!(s.execute(INSPECT, &query).is_err());
    assert_eq!(s.revision(), before);
}
