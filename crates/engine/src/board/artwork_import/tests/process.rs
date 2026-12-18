use super::*;
use crate::{
    board::{
        drc, fill,
        track::tests::{copper_layers, route, view},
        zones,
    },
    persistence::decode_documents,
};

const ANTENNA: &[(i32, &str)] = &[(0, "LWPOLYLINE"), (10, "0"), (20, "0"), (10, "0"), (20, "2"), (10, "4"), (20, "2")];
const SPLINE: &[(i32, &str)] = &[
    (0, "SPLINE"),
    (71, "2"),
    (40, "0"),
    (40, "0"),
    (40, "0"),
    (40, "1"),
    (40, "1"),
    (40, "1"),
    (10, "4"),
    (20, "2"),
    (10, "6"),
    (20, "4"),
    (10, "8"),
    (20, "2"),
];
const LOGO: &[(i32, &str)] = &[
    (0, "HATCH"),
    (70, "1"),
    (91, "2"),
    (92, "3"),
    (72, "0"),
    (73, "1"),
    (93, "4"),
    (10, "10"),
    (20, "0"),
    (10, "15"),
    (20, "0"),
    (10, "15"),
    (20, "5"),
    (10, "10"),
    (20, "5"),
    (97, "0"),
    (92, "2"),
    (72, "0"),
    (73, "1"),
    (93, "4"),
    (10, "11"),
    (20, "1"),
    (10, "14"),
    (20, "1"),
    (10, "14"),
    (20, "4"),
    (10, "11"),
    (20, "4"),
    (97, "0"),
    (75, "0"),
];

fn assigned_board() -> (Session, Uuid, Uuid) {
    let mut s = fill::tests::fixture(zones::Connection::Solid, 0);
    let zone = view(&s).zones()[0].clone();
    s.apply(zones::DELETE_ZONES, &json!({"zones":[zone.id],"expected_revision":s.revision()})).unwrap();
    let top = copper_layers(&s)[0];
    let lines = view(&s).ratsnest().unwrap().lines;
    for line in &lines {
        let (a, b) = (line.from.position, line.to.position);
        let y = if lines.iter().filter(|other| other.net == line.net).count() == 2 { 5_000_000 } else { -1_000_000 };
        route(&mut s, top, &[a, pt(a.x_nm, y), pt(b.x_nm, y), b]).unwrap();
    }
    (s, top, zone.net)
}

#[test]
fn antenna_and_holed_logo_round_trip_as_one_edit() {
    let (mut s, top, net) = assigned_board();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let text = dxf_text(&[ANTENNA, LOGO, SPLINE], Some("4"));
    let mut params = json!({"layer":top,"net":net,"format":"dxf","text":text,"stroke_nm":250_000,"origin":pt(0,20_000_000),"dry_run":true});
    let preview = import(&mut s, params.clone()).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let report = &preview["artwork_import"];
    assert_eq!(report["conflicts"], json!([]));
    assert_eq!(report["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(report["zones"].as_array().unwrap().len(), 1);
    assert_eq!(report["tolerance_nm"], 1000);
    let entities = report["entities"].as_array().unwrap();
    assert_eq!(entities.iter().map(|e| e["status"].as_str().unwrap()).collect::<Vec<_>>(), ["exact", "exact", "approximated"]);
    assert_eq!(entities[2]["kind"], "SPLINE");
    assert!((1..=1000).contains(&entities[2]["max_error_nm"].as_i64().unwrap()));
    params["dry_run"] = json!(false);
    let result = import(&mut s, params).unwrap();
    let applied = &result["artwork_import"];
    for field in ["entities", "tracks", "zones", "conflicts"] {
        assert_eq!(applied[field], report[field]);
    }
    let board = view(&s);
    assert_eq!(board.zones().len(), 1);
    assert_eq!(board.zones()[0].net, net);
    assert_eq!(board.zones()[0].holes.len(), 1);
    let ids: Vec<Uuid> = serde_json::from_value(applied["track_ids"].clone()).unwrap();
    let tracks: Vec<_> = ids.iter().map(|id| board.tracks().iter().find(|t| t.id == *id).unwrap()).collect();
    assert!(tracks.len() > 3 && tracks.windows(2).all(|pair| pair[0].end == pair[1].start));
    assert!(tracks.iter().all(|t| t.layer == top && t.width_nm == 250_000));
    let drc = board.check_design(board.effective_rules().values);
    assert_eq!(drc.total, 0, "{:?}", drc.violations);
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let inspection = reopened.boards().next().unwrap().inspect_routed();
    for id in ids {
        assert_eq!(inspection.tracks.iter().find(|t| t["id"] == json!(id)).unwrap()["net_id"], json!(net));
    }
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

#[test]
fn mask_gerber_and_floating_pour_keep_the_logo_hole() {
    let mut s = session();
    drc::tests::outline(&mut s);
    let mask =
        view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Mask && l.side == Some(crate::board::setup::Side::Front)).unwrap().id;
    let text = dxf_text(&[LOGO, ANTENNA, &[(0, "TEXT"), (1, "caption")]], Some("4"));
    let params = json!({"format":"dxf","layer":mask,"text":text,"origin":pt(0,20_000_000),"skip_unsupported":true});
    let result = import(&mut s, params).unwrap();
    let rows = result["artwork_import"]["entities"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows[1..].iter().all(|r| r["status"] == "dropped" && r["reason"].is_string()));
    let drawings = drawings_on(&s, mask);
    assert!(drawings.iter().all(|d| d.filled && d.stroke_nm.is_none()));
    assert_eq!(drawings.iter().map(|d| twice_area(&d.points).abs()).sum::<i128>(), 32_000_000_000_000);
    let output = view(&s).fabrication_outputs().unwrap();
    let gerber = output.iter().find(|file| file.name.ends_with("-Mask_Top.gbr")).unwrap();
    assert_eq!(gerber.contents.matches("G36*").count(), drawings.len());
    let top = copper_layers(&s)[0];
    let params = json!({"format":"dxf","layer":top,"text":dxf_text(&[LOGO],None),"origin":pt(0,20_000_000)});
    import(&mut s, params).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let poured = reopened.boards().next().unwrap().fill_for_check().unwrap();
    let region = &poured.zones[0].islands[0].region;
    assert_eq!(region.contains([10_500_000, 18_000_000]).unwrap(), Some(true));
    assert_eq!(region.contains([12_000_000, 18_000_000]).unwrap(), Some(false));
}

#[test]
fn short_clearance_and_clipped_pour_preview_but_do_not_publish() {
    let (mut s, top, net) = assigned_board();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let pads = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap().pads;
    let (a, b) = (pads[0].center, pads[1].center);
    let mid = pt((a.x_nm + b.x_nm) / 2, a.y_nm);
    for (x, y, kind) in [("2", "0", "short"), ("0", "0.2", "clearance")] {
        let text = dxf_text(&[&[(0, "LINE"), (10, "0"), (20, "0"), (11, x), (21, y)]], None);
        let origin = if kind == "short" { pt(mid.x_nm - 1_000_000, mid.y_nm) } else { mid };
        let mut params = json!({"format":"dxf","layer":top,"net":net,"text":text,"stroke_nm":150_000,"origin":origin,"dry_run":true});
        let preview = import(&mut s, params.clone()).unwrap();
        let conflicts = preview["artwork_import"]["conflicts"].as_array().unwrap();
        assert!(conflicts.iter().any(|c| c["kind"] == kind && c["at"]["x_nm"].is_number()), "{conflicts:?}");
        params["dry_run"] = json!(false);
        assert!(message(import(&mut s, params).unwrap_err()).contains("x_nm"));
    }
    let params = json!({"format":"dxf","layer":top,"text":dxf_text(&[LOGO],None),"origin":pt(12_000_000,20_000_000)});
    assert!(message(import(&mut s, params).unwrap_err()).contains("clip"));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}
