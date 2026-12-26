use super::*;
use crate::board::arc::{ArcTrack, Direction, SET_ARCS};
use crate::board::impedance::{CHECK_WIDTHS, SET};
use crate::board::setup::LayerPurpose;
use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record};
use crate::board::track::tests::{copper_layers, route, routed_fixture, view};
use crate::board::track::{DEFAULT_WIDTH_NM, SET_TRACK_WIDTH, Track, lands};
use crate::error_codes::ErrorCode;
use crate::persistence::{decode_documents, encode_documents};
use crate::{ADD_DRAWING, ADD_TRACKS, ADD_VIA, SessionScope};

const PROFILE: Uuid = Uuid::from_u128(0x50);
const OTHER: Uuid = Uuid::from_u128(0x51);

/// A single-ended profile whose rows are `(signal layer, declared width)`; `None` declares no width.
fn profile(id: Uuid, name: &str, rows: &[(Uuid, Option<u32>)]) -> Value {
    let layers: Vec<Value> = rows
        .iter()
        .map(|(signal, width)| match width {
            Some(width) => json!({"signal":signal,"dimensions":{"width_nm":width}}),
            None => json!({"signal":signal}),
        })
        .collect();
    json!({"id":id,"name":name,"target":{"mode":"single_ended","nominal_milliohm":50000,"tolerance_milliohm":2500},"layers":layers})
}

fn set_profiles(session: &mut Session, profiles: Value) {
    session.apply(SET, &json!({"profiles":profiles,"expected_revision":session.revision()})).unwrap();
}

/// The routed fixture with its first airwire routed on front copper as three segments that leave
/// both pads vertically. Returns the session, the front and back layers, the bound pad address,
/// a pad address on the other net, and the three track IDs.
fn routed() -> (Session, Uuid, Uuid, String, String, Vec<Uuid>) {
    let mut s = routed_fixture();
    let ratsnest = view(&s).ratsnest().unwrap();
    let line = ratsnest.lines[0].clone();
    let other = ratsnest.lines.iter().find(|airwire| airwire.net != line.net).unwrap().from.clone();
    let layers = copper_layers(&s);
    let (from, to) = (line.from.position, line.to.position);
    let y = from.y_nm.max(to.y_nm) + 2_000_000;
    let path = [from, Point { x_nm: from.x_nm, y_nm: y }, Point { x_nm: to.x_nm, y_nm: y }, to];
    route(&mut s, layers[0], &path).unwrap();
    let tracks: Vec<Uuid> = view(&s).tracks().iter().map(|track| track.id).collect();
    assert_eq!(tracks.len(), 3, "one three-segment route");
    let pad = format!("{}:{}", line.from.footprint, line.from.pad.number.as_str());
    let other = format!("{}:{}", other.footprint, other.pad.number.as_str());
    (s, layers[0], layers[1], pad, other, tracks)
}

/// The routed fixture with its tracks replaced by one continuous chain of `count` default-width
/// segments: the first leaves the bound pad's center vertically, the rest run along a row
/// 2 mm above every pad, so every segment is on the bound pad's net, never touches another pad,
/// and fails a 0.3 mm profile row. Track IDs run in reverse input order so report sorting is
/// exercised. Returns the session and the bound pad address.
fn chained(count: usize) -> (Session, String) {
    let (mut s, front, _, pad, _, tracks) = routed();
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let start = lands(view(&s)).into_iter().find(|land| format!("{}:{}", land.key.0, land.key.1) == pad).unwrap().center;
    let snapshot = s.snapshot().unwrap();
    let path = snapshot.board_document_path().unwrap();
    let mut docs = encode_documents(snapshot).unwrap();
    let mut native: Value = serde_json::from_slice(&docs[&path]).unwrap();
    let seed: Track = serde_json::from_value(native["tracks"][0].clone()).unwrap();
    let row = start.y_nm + 2_000_000;
    let chain: Vec<Track> = (0..count)
        .map(|i| {
            let mut track = seed.clone();
            track.id = Uuid::from_u128((count - i) as u128);
            track.width_nm = DEFAULT_WIDTH_NM;
            if i == 0 {
                track.start = start;
                track.end = Point { x_nm: start.x_nm, y_nm: row };
            } else {
                let x0 = start.x_nm + (i as i64 - 1) * 50_000;
                track.start = Point { x_nm: x0, y_nm: row };
                track.end = Point { x_nm: x0 + 50_000, y_nm: row };
            }
            track
        })
        .collect();
    native["tracks"] = json!(chain);
    docs.insert(path, serde_json::to_vec(&native).unwrap());
    s.open_snapshot(decode_documents(&docs).unwrap());
    assert_ne!(tracks[0], Uuid::from_u128(1), "fixture IDs never collide with chain IDs");
    (s, pad)
}

/// Append one straight segment per consecutive point pair, copied from track `seed`, through the
/// saved board document rather than the editor, so copper the editor refuses can be checked.
fn inject_path(session: &mut Session, seed: Uuid, points: &[Point]) {
    let snapshot = session.snapshot().unwrap();
    let path = snapshot.board_document_path().unwrap();
    let mut docs = encode_documents(snapshot).unwrap();
    let mut native: Value = serde_json::from_slice(&docs[&path]).unwrap();
    let tracks = native["tracks"].as_array_mut().unwrap();
    let seed: Track = serde_json::from_value(tracks.iter().find(|track| track["id"] == json!(seed)).unwrap().clone()).unwrap();
    for (index, pair) in points.windows(2).enumerate() {
        let mut track = seed.clone();
        track.id = Uuid::from_u128(0x5100 + index as u128);
        (track.start, track.end) = (pair[0], pair[1]);
        tracks.push(json!(track));
    }
    docs.insert(path, serde_json::to_vec(&native).unwrap());
    session.open_snapshot(decode_documents(&docs).unwrap());
}

fn check(session: &mut Session, bindings: Value) -> Result<Value, CommandError> {
    session.execute(CHECK_WIDTHS, &json!({ "bindings": bindings })).map(|result| result["impedance_width_check"].clone())
}

fn widen(session: &mut Session, tracks: &[Uuid]) {
    session.apply(SET_TRACK_WIDTH, &json!({"tracks":tracks,"width_nm":300_000,"expected_revision":session.revision()})).unwrap();
}

/// One narrow segment on a bound net is the only finding, with its measured and required width;
/// widening it makes the geometry conform. The check never edits the board.
#[test]
fn a_narrow_segment_on_a_bound_net_is_reported_until_widened() {
    let (mut s, front, _, pad, _, tracks) = routed();
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    widen(&mut s, &tracks[..2]);
    let (revision, before) = (s.revision(), encode_documents(s.snapshot().unwrap()).unwrap());
    let report = check(&mut s, json!([{"copper":pad,"profile":PROFILE}])).unwrap();
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), (revision, before), "the check is read-only");
    assert_eq!(report["status"], "geometry_differs");
    assert_eq!(report["basis"], "declared_dimensions");
    assert_eq!(
        (report["checked_tracks"].as_u64(), report["conforming_tracks"].as_u64(), report["total_findings"].as_u64()),
        (Some(3), Some(2), Some(1))
    );
    assert!(report["summary"].as_str().unwrap().contains("not calculated or verified"));
    let finding = &report["findings"][0];
    assert_eq!(finding["kind"], "width_mismatch");
    assert_eq!(finding["track"], json!(tracks[2]));
    assert_eq!(finding["layer"], json!(front));
    assert_eq!(finding["profile"], json!(PROFILE));
    assert_eq!((finding["measured_width_nm"].as_i64(), finding["required_width_nm"].as_i64()), (Some(DEFAULT_WIDTH_NM), Some(300_000)));
    assert!(finding["message"].as_str().unwrap().contains("250000 nm"));

    // Binding by a track on the same net gives the same report.
    let by_track = check(&mut s, json!([{"copper":tracks[0].to_string(),"profile":PROFILE}])).unwrap();
    assert_eq!(by_track["findings"], report["findings"]);

    widen(&mut s, &tracks[2..]);
    let report = check(&mut s, json!([{"copper":pad,"profile":PROFILE},{"copper":tracks[1].to_string(),"profile":PROFILE}])).unwrap();
    assert_eq!(report["status"], "geometry_conforms");
    assert_eq!((report["checked_tracks"].as_u64(), report["total_findings"].as_u64()), (Some(3), Some(0)));
}

#[test]
fn one_120_um_segment_against_a_150_um_profile_has_one_finding() {
    let (mut s, front, _, pad, _, tracks) = routed();
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(150_000))])]));
    for (ids, width) in [(&tracks[..2], 150_000), (&tracks[2..], 120_000)] {
        s.apply(SET_TRACK_WIDTH, &json!({"tracks":ids,"width_nm":width,"expected_revision":s.revision()})).unwrap();
    }
    let report = check(&mut s, json!([{"copper":pad,"profile":PROFILE}])).unwrap();
    assert_eq!(report["total_findings"], 1);
    let finding = &report["findings"][0];
    assert_eq!(finding["kind"], "width_mismatch");
    assert_eq!(finding["track"], json!(tracks[2]));
    assert_eq!(finding["layer"], json!(front));
    assert_eq!(finding["measured_width_nm"], 120_000);
    assert_eq!(finding["required_width_nm"], 150_000);
}

/// A via at the route bend identifies the same intended net as its pad; only tracks are measured.
#[test]
fn a_via_uuid_binds_the_same_tracks_as_a_pad() {
    let (mut s, front, _, pad, _, _) = routed();
    let at = view(&s).tracks()[0].end;
    s.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let via = view(&s).vias()[0].id.to_string();
    let before = s.inspect();
    let by_pad = check(&mut s, json!([{"copper":pad,"profile":PROFILE}])).unwrap();
    let by_via = check(&mut s, json!([{"copper":via,"profile":PROFILE}])).unwrap();
    assert_eq!(by_via["bindings"][0]["copper"], via);
    assert_eq!(by_via["checked_tracks"], 3);
    assert_eq!(by_via["total_findings"], 3);
    assert_eq!(by_via["findings"], by_pad["findings"]);
    assert_eq!(s.inspect(), before);
}

/// A profile without a row for the track's layer, or a row without a width, is reported rather
/// than treated as conforming; tracks on unbound nets are not checked.
#[test]
fn missing_layer_rows_and_widths_are_findings_and_unbound_nets_are_skipped() {
    let (mut s, front, back, pad, other, _) = routed();
    set_profiles(&mut s, json!([profile(PROFILE, "Back only", &[(back, Some(300_000))]), profile(OTHER, "No width", &[(front, None)])]));
    let report = check(&mut s, json!([{"copper":pad,"profile":PROFILE}])).unwrap();
    assert_eq!(report["total_findings"].as_u64(), Some(3));
    assert!(
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|finding| finding["kind"] == "layer_not_in_profile" && finding.get("required_width_nm").is_none())
    );
    let report = check(&mut s, json!([{"copper":pad,"profile":OTHER}])).unwrap();
    assert!(report["findings"].as_array().unwrap().iter().all(|finding| finding["kind"] == "width_not_declared"));
    assert_eq!(report["status"], "geometry_differs");
    let report = check(&mut s, json!([{"copper":other,"profile":PROFILE}])).unwrap();
    assert_eq!((report["status"].as_str(), report["checked_tracks"].as_u64()), (Some("no_bound_copper"), Some(0)));
}

/// Unknown profiles and copper are lookup failures; contradictory or malformed bindings are refused.
#[test]
fn unknown_or_contradictory_bindings_are_refused() {
    let (mut s, front, _, pad, _, tracks) = routed();
    set_profiles(&mut s, json!([profile(PROFILE, "A", &[(front, Some(300_000))]), profile(OTHER, "B", &[(front, Some(250_000))])]));
    let revision = s.revision();
    assert!(matches!(check(&mut s, json!([{"copper":pad,"profile":Uuid::from_u128(9)}])), Err(CommandError::NotFound(_))));
    assert!(matches!(check(&mut s, json!([{"copper":"footprint-99:1","profile":PROFILE}])), Err(CommandError::NotFound(_))));
    assert!(matches!(
        check(&mut s, json!([{"copper":pad,"profile":PROFILE},{"copper":tracks[0].to_string(),"profile":OTHER}])),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(check(&mut s, json!([])).is_err());
    assert!(check(&mut s, json!([{"copper":"","profile":PROFILE}])).is_err());
    assert!(check(&mut s, json!([{"copper":pad,"profile":PROFILE,"extra":true}])).is_err());
    assert_eq!(s.revision(), revision);
}

/// Published schema bounds and runtime binding validation agree on copper text, profile UUIDs,
/// array length limits and unknown fields, without mutating the session on any refusal.
#[test]
fn command_contract_and_runtime_reject_malformed_bindings() {
    let (mut s, front, _, pad, _, _) = routed();
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let published = crate::command(CHECK_WIDTHS).unwrap().to_json();
    let bindings = &published["params"]["properties"]["bindings"];
    assert_eq!((bindings["minItems"].as_u64(), bindings["maxItems"].as_u64()), (Some(1), Some(MAX_BINDINGS as u64)));
    assert_eq!(bindings["items"]["type"], "object");
    let item = &bindings["items"]["properties"];
    assert_eq!(item["copper"]["maxLength"], json!(MAX_COPPER_ADDRESS));
    assert!(item["copper"]["pattern"].as_str().is_some_and(|p| p.contains(r"\u00A0")));
    assert!(item["copper"]["not"]["pattern"].is_string());
    assert_eq!(item["profile"]["not"]["const"], json!(Uuid::nil()));

    let before = s.inspect();
    let too_many: Vec<Value> = (0..=MAX_BINDINGS).map(|_| json!({"copper":pad,"profile":PROFILE})).collect();
    let oversized_copper = "a".repeat(MAX_COPPER_ADDRESS + 1);
    for invalid in [
        json!("not-an-array"),
        json!([]),
        json!(too_many),
        json!([[pad, PROFILE]]),
        json!([null]),
        json!([pad]),
        json!([{"copper":format!(" {pad}"),"profile":PROFILE}]),
        json!([{"copper":format!("{pad}\u{00a0}"),"profile":PROFILE}]),
        json!([{"copper":"pad\u{0085}1","profile":PROFILE}]),
        json!([{"copper":"pad\n1","profile":PROFILE}]),
        json!([{"copper":oversized_copper,"profile":PROFILE}]),
        json!([{"copper":pad,"profile":Uuid::nil()}]),
        json!([{"copper":pad,"profile":"00000000000000000000000000000050"}]),
        json!([{"copper":pad,"profile":PROFILE,"extra":1}]),
    ] {
        let error = check(&mut s, invalid.clone()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams, "{invalid}: {error}");
        assert_eq!(s.inspect(), before);
    }

    // Object bindings (including uppercase hyphenated UUIDs) match the published schema and runtime parser.
    assert_eq!(check(&mut s, json!([{"copper":pad,"profile":PROFILE}])).unwrap()["status"], "geometry_differs");
    let upper = PROFILE.to_string().to_uppercase();
    assert_eq!(check(&mut s, json!([{"copper":pad,"profile":upper}])).unwrap()["status"], "geometry_differs");
}

/// Floating copper without a net is refused as `invalid_params`; shorted copper is refused as
/// `unavailable` when bound directly, and produces `ambiguous_net` when reached from an unshorted
/// pad on the bound net.
#[test]
fn shorted_and_floating_copper_report_ambiguous_net_and_refuse_invalid_bindings() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    // Even when widths match, the short prevents deciding which profile applies.
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(250_000))])]));

    // Add a floating track far from every pad.
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer": front,
            "width_nm": 250_000,
            "points": [{"x_nm": 40_000_000, "y_nm": 40_000_000}, {"x_nm": 45_000_000, "y_nm": 40_000_000}],
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let floating = view(&s).tracks()[0].id;
    let err = check(&mut s, json!([{"copper":floating.to_string(),"profile":PROFILE}])).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams, "{err}");

    // Short one pad of ACCEPTED to a pad on another net while leaving a third ACCEPTED pad unshorted.
    let board_lands = lands(view(&s));
    let mut accepted: Vec<_> = board_lands.iter().filter(|l| l.net.as_deref() == Some("ACCEPTED")).collect();
    accepted.sort_by_key(|l| l.center.x_nm);
    assert_eq!(accepted.len(), 3);
    let other = board_lands.iter().find(|l| l.net.is_some() && l.net.as_deref() != Some("ACCEPTED")).unwrap();
    let bound_pad = format!("{}:{}", accepted[0].key.0, accepted[0].key.1);
    let shorted_pad = format!("{}:{}", accepted[2].key.0, accepted[2].key.1);

    // The editor refuses a track that joins two nets, so the short is written into the saved
    // board document, as an imported or externally edited board could hold it.
    let y = accepted[2].center.y_nm.max(other.center.y_nm) + 3_000_000;
    let short_path = [accepted[2].center, Point { x_nm: accepted[2].center.x_nm, y_nm: y }, Point { x_nm: other.center.x_nm, y_nm: y }, other.center];
    assert!(route(&mut s, front, &short_path).is_err(), "the editor never creates the short itself");
    inject_path(&mut s, floating, &short_path);
    let short_tracks: Vec<Uuid> = view(&s).tracks().iter().filter(|t| t.id != floating).map(|t| t.id).collect();
    assert_eq!(short_tracks.len(), 3);

    // Direct binding on the shorted pad or any shorting track is refused as Unavailable.
    for copper in [shorted_pad, short_tracks[0].to_string()] {
        let err = check(&mut s, json!([{"copper":copper,"profile":PROFILE}])).unwrap_err();
        assert_eq!(err.code(), ErrorCode::Unavailable, "{copper}: {err}");
    }

    // Binding via the unshorted ACCEPTED pad checks the shorting segments and flags AmbiguousNet.
    let report = check(&mut s, json!([{"copper":bound_pad,"profile":PROFILE}])).unwrap();
    assert_eq!(report["status"], "geometry_differs");
    assert_eq!(
        (report["checked_tracks"].as_u64(), report["conforming_tracks"].as_u64(), report["total_findings"].as_u64()),
        (Some(3), Some(0), Some(3))
    );
    assert_eq!(
        report["summary"],
        "3 of 3 routed segments need review. See findings for width or connectivity details. Impedance is not calculated or verified."
    );
    for finding in report["findings"].as_array().unwrap() {
        assert_eq!(finding["kind"], "ambiguous_net");
        assert_eq!(finding["measured_width_nm"], 250_000);
        assert!(finding.get("profile").is_none());
        assert!(finding.get("required_width_nm").is_none());
    }
}

/// Boards with arc tracks or teardrops are refused as `unavailable` without editing the board.
#[test]
fn arc_and_teardrop_boards_are_refused_without_editing() {
    // 1. Arc board refusal
    let (mut arc_session, front, _, pad, _, _) = routed();
    set_profiles(&mut arc_session, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let board_id = view(&arc_session).target.board;
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa101),
        layer: front,
        width_nm: 250_000,
        center: Point { x_nm: 30_000_000, y_nm: 30_000_000 },
        start: Point { x_nm: 29_000_000, y_nm: 30_000_000 },
        end: Point { x_nm: 31_000_000, y_nm: 30_000_000 },
        direction: Direction::Clockwise,
    };
    arc_session.apply(SET_ARCS, &json!({"board":board_id,"expected_revision":arc_session.revision(),"arcs":[arc]})).unwrap();
    let before = arc_session.inspect();
    let err = check(&mut arc_session, json!([{"copper":pad,"profile":PROFILE}])).unwrap_err();
    assert_eq!(err.code(), ErrorCode::Unavailable, "{err}");
    assert_eq!(arc_session.inspect(), before);

    // 2. Teardrop board refusal
    let (mut td_session, front, _, pad, _, _) = routed();
    set_profiles(&mut td_session, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let target = view(&td_session).target;
    let outline = view(&td_session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [(-50_000_000, -50_000_000), (50_000_000, -50_000_000), (50_000_000, 50_000_000), (-50_000_000, 50_000_000)]
        .map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    td_session
        .apply(ADD_DRAWING, &json!({"board":target.board,"layer":outline,"points":corners,"closed":true,"expected_revision":td_session.revision()}))
        .unwrap();
    let center = Point { x_nm: 30_000_000, y_nm: 30_000_000 };
    let outer = Point { x_nm: 36_000_000, y_nm: 30_000_000 };
    td_session
        .apply(ADD_VIA, &json!({"at":center,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":td_session.revision()}))
        .unwrap();
    td_session
        .apply(ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":[center,outer],"expected_revision":td_session.revision()}))
        .unwrap();
    let via_id = view(&td_session).vias()[0].id;
    let track_id = view(&td_session).tracks().iter().find(|t| t.start == center).unwrap().id;
    let record = Record {
        id: Uuid::from_u128(0x7d01),
        via: via_id,
        track: track_id,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    td_session
        .execute(
            EDIT_TEARDROPS,
            &json!({"board":target.board,"expected_revision":td_session.revision(),"edits":{"add":[record],"remove":[]},"dry_run":false}),
        )
        .unwrap();
    let before = td_session.inspect();
    let err = check(&mut td_session, json!([{"copper":pad,"profile":PROFILE}])).unwrap_err();
    assert_eq!(err.code(), ErrorCode::Unavailable, "{err}");
    assert_eq!(td_session.inspect(), before);
}

/// More than `MAX_LISTED` findings preserve exact `total_findings` and `conforming_tracks`,
/// truncate deterministically in `(track, kind)` order, and compute midpoints without overflow.
#[test]
fn large_findings_are_deterministically_truncated_and_midpoint_never_overflows() {
    let high = segment_midpoint(Point { x_nm: i64::MAX - 4, y_nm: i64::MIN + 2 }, Point { x_nm: i64::MAX, y_nm: i64::MIN });
    assert_eq!(high, Point { x_nm: i64::MAX - 2, y_nm: i64::MIN + 1 });

    let total_tracks = MAX_LISTED + 5;
    let (s, pad) = chained(total_tracks);
    let mut job = s.prepare_impedance_width_check(&json!({"bindings":[{"copper":pad,"profile":PROFILE}]})).unwrap();
    while !job.step(256) {
        assert!(job.findings.len() <= MAX_LISTED, "the report cap applies during scanning, not just after sorting");
    }
    let report = job.take_result().unwrap().unwrap()["impedance_width_check"].clone();
    assert_eq!(report["status"], "geometry_differs");
    assert_eq!(report["checked_tracks"].as_u64(), Some(total_tracks as u64));
    assert_eq!(report["total_findings"].as_u64(), Some(total_tracks as u64));
    assert_eq!(report["conforming_tracks"].as_u64(), Some(0));
    let listed = report["findings"].as_array().unwrap();
    assert_eq!(listed.len(), MAX_LISTED);
    assert_eq!(listed[0]["track"], json!(Uuid::from_u128(1)));
    assert_eq!(listed[MAX_LISTED - 1]["track"], json!(Uuid::from_u128(MAX_LISTED as u128)));
}

/// The track comparison phase covers both chains in batches of 256 tracks. The batch count
/// tests yielding, not work within a batch. Print total check time for the release benchmark.
#[test]
fn width_check_compares_bound_tracks_in_budgeted_batches() {
    for count in [1024usize, 8192] {
        let (s, pad) = chained(count);
        let started = std::time::Instant::now();
        let mut job = s.prepare_impedance_width_check(&json!({"bindings":[{"copper":pad,"profile":PROFILE}]})).unwrap();
        let mut track_batches = 0;
        loop {
            if job.progress().stage == "Checking track widths" {
                track_batches += 1;
            }
            if job.step(256) {
                break;
            }
        }
        let elapsed = started.elapsed();
        let report = job.take_result().unwrap().unwrap();
        assert_eq!(report["impedance_width_check"]["checked_tracks"].as_u64(), Some(count as u64));
        assert_eq!(report["impedance_width_check"]["total_findings"].as_u64(), Some(count as u64));
        assert_eq!(track_batches, count.div_ceil(256));
        eprintln!("impedance width check: {count} bound tracks, {track_batches} track batches, {elapsed:?} total");
    }
}

/// Resumable width checks yield incrementally, honor zero budget, support drop-to-cancel,
/// reuse the session's clearance cache, agree with `execute`, and run in read-only sessions.
#[test]
fn resumable_width_check_job_yields_caches_and_cancels_cleanly() {
    let (mut s, front, _, pad, _, _) = routed();
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let params = json!({"bindings":[{"copper":pad,"profile":PROFILE}]});
    let before_snapshot = s.snapshot().unwrap();
    let before = s.inspect();

    // 1. Cold resumable run yields across multiple steps and refuses to progress on budget 0.
    let mut job = s.prepare_impedance_width_check(&params).unwrap();
    assert!(!job.step(0), "zero budget must do no work");
    assert!(job.take_result().unwrap().is_none());
    let mut steps = 0usize;
    while !job.step(1) {
        steps += 1;
    }
    assert!(steps >= 4, "cold job must yield across phases, got {steps}");
    let cold_report = job.take_result().unwrap().expect("completed job must yield report");
    assert!(job.take_result().unwrap().is_none(), "result is consumed once");

    // 2. Dropping an unfinished job cancels cleanly without editing the session.
    let mut canceled = s.prepare_impedance_width_check(&params).unwrap();
    assert!(!canceled.step(1));
    drop(canceled);
    assert!(Arc::ptr_eq(&before_snapshot, &s.snapshot().unwrap()));
    assert_eq!(s.inspect(), before);

    // 3. Warm clearance cache skips projection phases and matches both cold and execute results.
    let target = view(&s).target;
    let _ = s.clearance_query(target, 100_000).unwrap();
    let cached = s.prepare_impedance_width_check(&params).unwrap();
    assert_eq!(cached.progress().stage, "Finding bound copper");
    let cached_report = cached.finish().unwrap();
    let direct_report = s.execute(CHECK_WIDTHS, &params).unwrap();
    assert_eq!(cached_report, cold_report);
    assert_eq!(direct_report, cold_report);

    // 4. Read-only sessions admit both execute and prepare_impedance_width_check.
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(before_snapshot);
    let read_only_report = reader.prepare_impedance_width_check(&params).unwrap().finish().unwrap();
    assert_eq!(read_only_report["impedance_width_check"], cold_report["impedance_width_check"]);
}

/// Build an accepted 1024-pad footprint definition JSON document for preparation-bound testing.
fn large_definition_json(id: &str) -> Value {
    let pads: Vec<Value> = (0..1024usize)
        .map(|i| {
            let col = (i % 32) as i64;
            let row = (i / 32) as i64;
            json!({
                "number": (i + 1).to_string(),
                "center": {"x_nm": (col - 16) * 500_000, "y_nm": (row - 16) * 500_000},
                "width_nm": 200_000,
                "height_nm": 200_000,
                "rotation": 0,
                "shape": "rectangle",
                "copper": "component_side"
            })
        })
        .collect();
    json!({
        "format": "pcbcraft-footprint/1",
        "library": "bench-lib",
        "id": id,
        "revision": 1,
        "name": format!("Large BGA {id}"),
        "license": "MIT",
        "source": {"kind": "original", "reference": "test", "locator": "synthetic 32x32 grid"},
        "pads": pads,
        "graphics": []
    })
}

/// Drive `job.worker_upload()` to completion and return `(steps, first_fragment_step, max_units, max_pads, max_bytes, response)`.
fn run_worker_upload(job: &WidthCheckJob) -> (usize, Option<usize>, usize, usize, usize, Result<Value, CommandError>) {
    let (header, mut upload) = job.worker_upload();
    let mut docs = std::collections::BTreeMap::<String, Vec<u8>>::new();
    let mut steps = 0usize;
    let mut first_fragment_step = None;
    let mut max_units = 0usize;
    let mut max_pads = 0usize;
    let mut max_bytes = 0usize;
    loop {
        steps += 1;
        let mut sent = 0usize;
        let done = upload
            .step(|path, bytes| {
                if first_fragment_step.is_none() {
                    first_fragment_step = Some(steps);
                }
                sent += bytes.len();
                max_bytes = max_bytes.max(bytes.len());
                docs.entry(path.to_owned()).or_default().extend_from_slice(bytes);
                Ok(())
            })
            .unwrap();
        assert!(upload.last_step_units() > 0 || sent > 0 || done, "worker upload step {steps} must make forward progress");
        max_units = max_units.max(upload.last_step_units());
        max_pads = max_pads.max(upload.last_step_pads());
        if done {
            break;
        }
    }
    let text: std::collections::BTreeMap<_, _> = docs.into_iter().map(|(path, bytes)| (path, String::from_utf8(bytes).unwrap())).collect();
    let raw = worker::execute(&header, &serde_json::to_string(&text).unwrap()).unwrap();
    let response = job.worker_response(&raw).unwrap();
    (steps, first_fragment_step, max_units, max_pads, max_bytes, response)
}

/// Browser input preparation streams large footprint definitions pad-by-pad rather than
/// encoding whole 1024-pad definitions in a single editor-thread batch.
#[test]
fn worker_upload_streams_large_definitions_in_bounded_steps_with_full_parity() {
    let (mut s, front, _, pad, _, _) = routed();
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let snapshot = s.snapshot().unwrap();
    let board_path = snapshot.board_document_path().unwrap();
    let mut docs = encode_documents(snapshot).unwrap();
    let mut native: Value = serde_json::from_slice(&docs[&board_path]).unwrap();
    let footprints = native["footprints"].as_array_mut().unwrap();
    let pad_numbers: Vec<String> = (1..=1024usize).map(|n| n.to_string()).collect();
    for i in 0..32usize {
        let def_id = format!("bga-1024-{i}");
        docs.insert(format!("library/footprints/bench-lib/{def_id}.r1.json"), serde_json::to_vec(&large_definition_json(&def_id)).unwrap());
        footprints.push(json!({
            "id": 10_000 + i as u64,
            "board_reference": format!("U{}", 100 + i),
            "definition": def_id,
            "definition_revision": 1,
            "library": "bench-lib",
            "mapping": {},
            "unconnected_pads": pad_numbers,
            "x_nm": -50_000_000 + (i as i64 % 8) * 20_000_000,
            "y_nm": -40_000_000 - (i as i64 / 8) * 20_000_000
        }));
    }
    docs.insert(board_path, serde_json::to_vec(&native).unwrap());
    if let Some(raw_project) = docs.get("project.json").cloned() {
        let mut proj: Value = serde_json::from_slice(&raw_project).unwrap();
        if proj.get("numeric_id_high_water").is_some() {
            proj["numeric_id_high_water"] = json!(20_000);
            docs.insert("project.json".into(), serde_json::to_vec(&proj).unwrap());
        }
    }
    s.open_snapshot(decode_documents(&docs).unwrap());

    let before = s.inspect();
    let params = json!({"bindings":[{"copper":pad,"profile":PROFILE}]});
    let expected = s.execute(CHECK_WIDTHS, &params);
    let job = s.prepare_impedance_width_check(&params).unwrap();
    let (steps, first_fragment_step, max_units, max_pads, max_bytes, actual) = run_worker_upload(&job);

    assert_eq!(first_fragment_step, Some(1), "first fragment must stream immediately without whole-definition staging");
    assert!(max_units <= 32, "one editor-thread step must encode at most 32 atomic units, got {max_units}");
    assert!(max_pads <= 32, "one editor-thread step must encode at most 32 pads, got {max_pads}");
    assert!(max_bytes <= 64 * 1024, "outgoing fragments must stay within 64 KiB, got {max_bytes}");
    assert!(steps >= 32 * 1024 / 32, "32x1024 pads must stream across at least 1024 steps, got {steps}");
    assert_eq!(actual, expected);
    assert_eq!(s.inspect(), before);
}

/// Worker streaming preserves exact parity with `execute` for both unbaselined boards
/// (schematic connectivity) and boards with explicit via net assignments (net registry).
#[test]
fn worker_upload_matches_execute_for_unbaselined_and_explicit_via_boards() {
    // 1. Explicit via net assignment on a baselined board.
    let (mut s, front, _, pad, _, _) = routed();
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let target = s.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    s.apply(
        ADD_VIA,
        &json!({
            "at": {"x_nm": -30_000_000, "y_nm": -30_000_000},
            "target": {"kind": "derived", "anchor": target},
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let assigned_via = view(&s).vias().iter().find(|via| via.net_assignment.is_some()).unwrap().id.to_string();
    for copper in [pad.as_str(), assigned_via.as_str()] {
        let params = json!({"bindings":[{"copper":copper,"profile":PROFILE}]});
        let expected = s.execute(CHECK_WIDTHS, &params);
        let job = s.prepare_impedance_width_check(&params).unwrap();
        let (_, _, max_units, _, max_bytes, actual) = run_worker_upload(&job);
        assert!(max_units <= 32);
        assert!(max_bytes <= 64 * 1024);
        assert_eq!(actual, expected);
    }

    // 2. Unbaselined board without explicit vias relying on live schematic connectivity and
    // stored/retired net numbers in `net_registry.records`.
    let mut unbaselined = routed_fixture();
    let accepted_baseline = unbaselined.project().unwrap().board.baseline.clone().unwrap();
    let unnamed = view(&unbaselined)
        .ratsnest()
        .unwrap()
        .lines
        .into_iter()
        .find(|line| accepted_baseline.net_name(line.net).as_deref() != Some("ACCEPTED"))
        .unwrap();
    let front = copper_layers(&unbaselined)[0];
    let (from, to) = (unnamed.from.position, unnamed.to.position);
    let y = from.y_nm.max(to.y_nm) + 2_000_000;
    route(&mut unbaselined, front, &[from, Point { x_nm: from.x_nm, y_nm: y }, Point { x_nm: to.x_nm, y_nm: y }, to]).unwrap();
    let unnamed_pad = format!("{}:{}", unnamed.from.footprint, unnamed.from.pad.number.as_str());
    set_profiles(&mut unbaselined, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));

    let unnamed_symbol = unbaselined.project().unwrap().symbols[1].id();
    let rev = unbaselined.revision();
    unbaselined.apply(crate::nets::PROMOTE, &json!({"anchor": {"symbol": unnamed_symbol, "terminal": "2"}, "expected_revision": rev})).unwrap();
    let mut project = (*unbaselined.snapshot().unwrap()).clone();
    let capture = crate::board::update::capture_source(&project).unwrap();
    let expected_num = {
        let registry = Arc::make_mut(&mut project.net_registry);
        let records = Arc::make_mut(&mut registry.records);
        let max_num = records.iter().filter_map(|rec| rec.generated_number).max().unwrap_or(0);
        let active = records
            .iter_mut()
            .find(|rec| matches!(rec.state, crate::nets::State::Active {}) && rec.primary.terminal == "2")
            .expect("promoted unnamed net record");
        let expected_num = max_num + 5;
        active.generated_number = Some(expected_num);
        let active_id = active.id;
        let retired = crate::nets::Record {
            id: Uuid::from_u128(0x9001),
            generated_number: Some(max_num + 1),
            state: crate::nets::State::Retired { snapshot: capture, reason: crate::nets::Retirement::Removed, successors: vec![active_id] },
            ..active.clone()
        };
        records.push(retired);
        records.sort_by_key(|rec| rec.id);
        expected_num
    };
    Arc::make_mut(&mut project.board).baseline = None;
    project.named_graph = Arc::default();
    for sheet in Arc::make_mut(&mut project.sheets) {
        sheet.connectivity = Arc::default();
    }
    unbaselined.open_snapshot(Arc::new(project));
    assert!(unbaselined.snapshot().unwrap().board.baseline.is_none());
    assert!(unbaselined.snapshot().unwrap().board.vias.is_empty());

    let expected_net = format!("Net-{expected_num:04}");
    let params = json!({"bindings":[{"copper":unnamed_pad,"profile":PROFILE}]});
    let expected = unbaselined.execute(CHECK_WIDTHS, &params).unwrap();
    assert_eq!(expected["impedance_width_check"]["bindings"][0]["net"], expected_net);
    let findings = expected["impedance_width_check"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 3);
    assert!(findings.iter().all(|finding| finding["net"] == expected_net));
    let job = unbaselined.prepare_impedance_width_check(&params).unwrap();
    let (_, _, max_units, _, max_bytes, actual) = run_worker_upload(&job);
    assert!(max_units <= 32);
    assert!(max_bytes <= 64 * 1024);
    assert_eq!(actual.unwrap(), expected);
}

/// Oversized variable-length records (64-bend schematic wire, 512-entry footprint layer artwork,
/// wide baseline alias lists, multi-pad mappings and multi-layer pad-stack overrides) stream in
/// resumable chunks within the 32-unit editor-thread step budget and match headless execution.
#[test]
fn worker_upload_streams_oversized_records_within_step_budget() {
    // 1. Legal 64-bend wire on an unbaselined board.
    let mut unbaselined = routed_fixture();
    let front = copper_layers(&unbaselined)[0];
    let accepted_baseline = unbaselined.project().unwrap().board.baseline.clone().unwrap();
    let unnamed = view(&unbaselined)
        .ratsnest()
        .unwrap()
        .lines
        .into_iter()
        .find(|line| accepted_baseline.net_name(line.net).as_deref() != Some("ACCEPTED"))
        .unwrap();
    let (from, to) = (unnamed.from.position, unnamed.to.position);
    let y = from.y_nm.max(to.y_nm) + 2_000_000;
    route(&mut unbaselined, front, &[from, Point { x_nm: from.x_nm, y_nm: y }, Point { x_nm: to.x_nm, y_nm: y }, to]).unwrap();
    let unnamed_pad = format!("{}:{}", unnamed.from.footprint, unnamed.from.pad.number.as_str());
    set_profiles(&mut unbaselined, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));

    let mut project = (*unbaselined.snapshot().unwrap()).clone();
    {
        let sheets = Arc::make_mut(&mut project.sheets);
        let wires = Arc::make_mut(&mut sheets[0].wires);
        assert!(!wires.is_empty(), "fixture must carry at least one schematic wire");
        wires[0].bends =
            Some((0..crate::wire::MAX_BENDS).map(|i| Point { x_nm: (i as i64) * 1_000_000, y_nm: ((i % 2) as i64) * 1_000_000 }).collect());
        for sheet in sheets.iter_mut() {
            sheet.connectivity = Arc::default();
        }
    }
    Arc::make_mut(&mut project.board).baseline = None;
    project.named_graph = Arc::default();
    unbaselined.open_snapshot(Arc::new(project));

    let params = json!({"bindings":[{"copper":unnamed_pad,"profile":PROFILE}]});
    let expected = unbaselined.execute(CHECK_WIDTHS, &params);
    let job = unbaselined.prepare_impedance_width_check(&params).unwrap();
    let (steps, first_fragment_step, max_units, max_pads, max_bytes, actual) = run_worker_upload(&job);
    assert_eq!(first_fragment_step, Some(1));
    assert!(steps >= 3, "64-bend wire must stream across multiple steps, got {steps}");
    assert!(max_units <= 32, "64-bend wire upload must stay within 32 units/step, got {max_units}");
    assert!(max_pads <= 32);
    assert!(max_bytes <= 64 * 1024);
    assert_eq!(actual, expected);

    // 2. Maximum-artwork footprint definition (512 artwork entries), >32 baseline net names,
    // >32 pad-stack copper overrides, and >32-pad mapping entry on a baselined board.
    let (mut s, front, _, pad, _, _) = routed();
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let mut project = (*s.snapshot().unwrap()).clone();
    {
        let board = Arc::make_mut(&mut project.board);
        let fp_key = board.footprints()[0].key().expect("placed footprint definition key");
        let def = Arc::make_mut(board.definitions.get_mut(&fp_key).expect("placed footprint definition"));
        def.user_layers.push(crate::board::user_artwork::Layer {
            id: "guide".into(),
            name: "Guide".into(),
            visibility: crate::board::user_artwork::Visibility::Board,
        });
        let artwork = crate::board::user_artwork::Artwork::Shape {
            layer: crate::board::user_artwork::LayerRef::User { id: "guide".into() },
            shape: crate::library_graphics::Graphic {
                geometry: crate::library_graphics::Geometry::Polyline {
                    points: vec![Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 1_000_000, y_nm: 0 }, Point { x_nm: 0, y_nm: 1_000_000 }],
                    closed: true,
                },
                stroke_nm: 0,
                fill: crate::library_graphics::Fill::Solid,
            },
        };
        def.layer_artwork = vec![artwork; crate::board::user_artwork::MAX_ARTWORK];

        let mut base_pad = def.pads[0].clone();
        base_pad.pad_stack = Some(Box::new(crate::board::padstack::PadStack {
            copper: (1..=40u8)
                .map(|index| crate::board::padstack::CopperOverride {
                    layer: crate::board::padstack::CopperSelector::Inner { index },
                    feature: crate::board::padstack::LayerFeature::Omitted,
                })
                .collect(),
            ..crate::board::padstack::PadStack::default()
        }));
        board.footprints[0].pad_overrides.insert(base_pad.number.clone(), base_pad);
        let mapping = board.footprints[0].mapping.get_or_insert_with(std::collections::BTreeMap::new);
        mapping.insert("EXTRA".into(), crate::library::parts::PadIds::Many((1..=40).map(|i| format!("X{i}")).collect()));

        let baseline = Arc::make_mut(board.baseline.as_mut().expect("baselined board"));
        baseline.nets[0].names = (0..40).map(|i| format!("ALIAS_{i}")).collect();
    }
    s.open_snapshot(Arc::new(project));

    let params = json!({"bindings":[{"copper":pad,"profile":PROFILE}]});
    let expected = s.execute(CHECK_WIDTHS, &params);
    let job = s.prepare_impedance_width_check(&params).unwrap();
    let (steps, first_fragment_step, max_units, max_pads, max_bytes, actual) = run_worker_upload(&job);
    assert_eq!(first_fragment_step, Some(1));
    assert!(steps >= crate::board::user_artwork::MAX_ARTWORK / 32, "512 artwork entries must stream across at least 16 steps, got {steps}");
    assert!(max_units <= 32, "max-artwork upload must stay within 32 units/step, got {max_units}");
    assert!(max_pads <= 32);
    assert!(max_bytes <= 64 * 1024);
    assert_eq!(actual, expected);
}

fn json_shape_weight(shape: &Value) -> usize {
    if let Some(poly) = shape.get("polygon") {
        return poly["points"].as_array().map_or(1, Vec::len).max(1);
    }
    if let Some(compound) = shape.get("compound") {
        return compound["geometry"]["primitives"].as_array().map_or(1, |primitives| {
            primitives
                .iter()
                .map(|p| if p["kind"] == "polygon" { p["points"].as_array().map_or(1, Vec::len).max(1) } else { 1 })
                .sum::<usize>()
                .max(1)
        });
    }
    1
}

fn json_feature_weight(feature: &Value) -> usize {
    if feature["kind"] == "shape" { json_shape_weight(&feature["land"]["geometry"]["shape"]) } else { 1 }
}

fn json_pad_weight(pad: &Value) -> usize {
    assert!(pad.get("opposite_copper").is_none());
    assert!(pad.get("pad_stack").is_none_or(|stack| stack == &json!({})));
    json_shape_weight(&pad["shape"])
}

fn json_pad_stack_chunk_weight(chunk: &Value) -> usize {
    if let Some(land) = chunk.get("OppositeCopper") {
        return json_shape_weight(&land["shape"]);
    }
    for key in ["MountingMask", "OppositeMask", "MountingPaste", "OppositePaste"] {
        if let Some(feature) = chunk.get(key) {
            return json_feature_weight(feature);
        }
    }
    if let Some(copper) = chunk.get("Copper") {
        return json_feature_weight(&copper["feature"]);
    }
    if let Some(opening) = chunk.get("MountingPasteOpening").or_else(|| chunk.get("OppositePasteOpening")) {
        return json_shape_weight(&opening["geometry"]["shape"]);
    }
    1
}

/// Count actual emitted wire-record members (independent of Upload's self-reported cost).
fn wire_record_actual_members(record: &Value) -> usize {
    let Some(obj) = record.as_object() else {
        return 1;
    };
    let Some((tag, payload)) = obj.iter().next() else {
        return 1;
    };
    match tag.as_str() {
        "Header" => {
            let setup = payload.get("setup");
            let materials = setup.and_then(|s| s["materials"].as_array()).map_or(0, Vec::len);
            let layers = setup.and_then(|s| s["layers"].as_array()).map_or(0, Vec::len);
            let strata = setup.and_then(|s| s["stackup"]["strata"].as_array()).map_or(0, Vec::len);
            1 + materials + layers + strata
        }
        "SetupLayers"
        | "SetupStrata"
        | "ProfileLayers"
        | "FootprintDefNonPlatedHoles"
        | "FootprintDefMechanicalSlots"
        | "FootprintDefUserLayers"
        | "FootprintDefLayerArtwork"
        | "FootprintDefNetTiePads"
        | "FootprintDefJumperGroupPads"
        | "FootprintDefOutlineCutoutPoints"
        | "FootprintDefOutlineSegmentPoints"
        | "BaselineNetNames"
        | "NetRecordHistory"
        | "SheetWireBends" => payload.as_array().map_or(1, Vec::len),
        "SheetLabel" => 1 + payload["imported_aliases"].as_array().map_or(0, Vec::len),
        "FootprintMappingChunk" => payload["pads"].as_array().map_or(1, Vec::len),
        "FootprintDefPad" => json_pad_weight(payload),
        "FootprintPadOverride" => json_pad_weight(&payload["pad"]),
        "FootprintDefPadStack" => json_pad_stack_chunk_weight(payload),
        "FootprintPadOverrideStack" => json_pad_stack_chunk_weight(&payload["chunk"]),
        _ => 1,
    }
}

/// Large net-registry histories (ambiguous branches and retired successors > 32 entries) stream
/// in bounded slices without embedding ID vectors in the header, keep active and empty-history
/// records advancing, and match headless execution.
#[test]
fn worker_upload_streams_large_net_registry_histories_within_step_budget() {
    let mut unbaselined = routed_fixture();
    let front = copper_layers(&unbaselined)[0];
    let accepted_baseline = unbaselined.project().unwrap().board.baseline.clone().unwrap();
    let unnamed = view(&unbaselined)
        .ratsnest()
        .unwrap()
        .lines
        .into_iter()
        .find(|line| accepted_baseline.net_name(line.net).as_deref() != Some("ACCEPTED"))
        .unwrap();
    let (from, to) = (unnamed.from.position, unnamed.to.position);
    let y = from.y_nm.max(to.y_nm) + 2_000_000;
    route(&mut unbaselined, front, &[from, Point { x_nm: from.x_nm, y_nm: y }, Point { x_nm: to.x_nm, y_nm: y }, to]).unwrap();
    let unnamed_pad = format!("{}:{}", unnamed.from.footprint, unnamed.from.pad.number.as_str());
    set_profiles(&mut unbaselined, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));

    let unnamed_symbol = unbaselined.project().unwrap().symbols[1].id();
    let rev = unbaselined.revision();
    unbaselined.apply(crate::nets::PROMOTE, &json!({"anchor": {"symbol": unnamed_symbol, "terminal": "2"}, "expected_revision": rev})).unwrap();

    let mut project = (*unbaselined.snapshot().unwrap()).clone();
    let capture = crate::board::update::capture_source(&project).unwrap();
    let ambiguous_branches: Vec<Uuid> = (1..=80u128).map(|i| Uuid::from_u128(0xA000 + i)).collect();
    let retired_successors: Vec<Uuid> = (1..=80u128).map(|i| Uuid::from_u128(0xB000 + i)).collect();
    let expected_num = {
        let registry = Arc::make_mut(&mut project.net_registry);
        let records = Arc::make_mut(&mut registry.records);
        let max_num = records.iter().filter_map(|rec| rec.generated_number).max().unwrap_or(0);
        let active = records
            .iter_mut()
            .find(|rec| matches!(rec.state, crate::nets::State::Active {}) && rec.primary.terminal == "2")
            .expect("promoted unnamed net record");
        let expected_num = max_num + 7;
        active.generated_number = Some(expected_num);
        let template = active.clone();
        records.push(crate::nets::Record {
            id: Uuid::from_u128(0x9001),
            generated_number: Some(max_num + 1),
            state: crate::nets::State::Ambiguous { snapshot: capture.clone(), branches: ambiguous_branches.clone() },
            ..template.clone()
        });
        records.push(crate::nets::Record {
            id: Uuid::from_u128(0x9002),
            generated_number: Some(max_num + 2),
            state: crate::nets::State::Retired {
                snapshot: capture.clone(),
                reason: crate::nets::Retirement::Merged,
                successors: retired_successors.clone(),
            },
            ..template.clone()
        });
        records.push(crate::nets::Record {
            id: Uuid::from_u128(0x9003),
            generated_number: Some(max_num + 3),
            state: crate::nets::State::Retired { snapshot: capture, reason: crate::nets::Retirement::Removed, successors: Vec::new() },
            ..template
        });
        records.sort_by_key(|rec| rec.id);
        expected_num
    };
    Arc::make_mut(&mut project.board).baseline = None;
    project.named_graph = Arc::default();
    for sheet in Arc::make_mut(&mut project.sheets) {
        sheet.connectivity = Arc::default();
    }
    unbaselined.open_snapshot(Arc::new(project));

    let expected_net = format!("Net-{expected_num:04}");
    let params = json!({"bindings":[{"copper":unnamed_pad,"profile":PROFILE}]});
    let expected = unbaselined.execute(CHECK_WIDTHS, &params).unwrap();
    assert_eq!(expected["impedance_width_check"]["bindings"][0]["net"], expected_net);

    let job = unbaselined.prepare_impedance_width_check(&params).unwrap();
    let (header, mut upload) = job.worker_upload();
    let mut docs = std::collections::BTreeMap::<String, Vec<u8>>::new();
    let mut steps = 0usize;
    let mut first_fragment_step = None;
    let mut max_units = 0usize;
    let mut max_actual_members = 0usize;
    let mut max_bytes = 0usize;
    let mut history_chunks = 0usize;
    let mut emitted_history_ids: Vec<Uuid> = Vec::new();
    let mut net_record_headers = 0usize;
    let mut carry = String::new();
    loop {
        steps += 1;
        let mut step_bytes = Vec::new();
        let done = upload
            .step(|path, bytes| {
                if first_fragment_step.is_none() {
                    first_fragment_step = Some(steps);
                }
                max_bytes = max_bytes.max(bytes.len());
                step_bytes.extend_from_slice(bytes);
                docs.entry(path.to_owned()).or_default().extend_from_slice(bytes);
                Ok(())
            })
            .unwrap();
        assert!(upload.last_step_units() > 0 || !step_bytes.is_empty() || done, "worker upload step {steps} must make forward progress");
        max_units = max_units.max(upload.last_step_units());
        carry.push_str(std::str::from_utf8(&step_bytes).unwrap());
        let mut step_actual = 0usize;
        while let Some(pos) = carry.find('\n') {
            let line = carry[..pos].to_owned();
            carry.drain(..=pos);
            if line.is_empty() {
                continue;
            }
            let record: Value = serde_json::from_str(&line).unwrap();
            if let Some(rec) = record.get("NetRecord") {
                net_record_headers += 1;
                let state = &rec["state"];
                if let Some(amb) = state.get("Ambiguous") {
                    assert!(amb.get("branches").is_none(), "NetRecord header must not embed ambiguous branches");
                }
                if let Some(ret) = state.get("Retired") {
                    assert!(ret.get("successors").is_none(), "NetRecord header must not embed retired successors");
                }
            }
            if let Some(ids) = record.get("NetRecordHistory").and_then(Value::as_array) {
                history_chunks += 1;
                assert!(!ids.is_empty() && ids.len() <= 32, "NetRecordHistory chunk must contain 1..=32 IDs, got {}", ids.len());
                for id in ids {
                    emitted_history_ids.push(Uuid::parse_str(id.as_str().unwrap()).unwrap());
                }
            }
            step_actual += wire_record_actual_members(&record);
        }
        assert!(step_actual <= 32, "step {steps} emitted {step_actual} actual members, exceeding 32");
        max_actual_members = max_actual_members.max(step_actual);
        if done {
            break;
        }
    }
    assert!(carry.is_empty(), "stream ended with trailing unterminated record");
    assert_eq!(first_fragment_step, Some(1));
    assert!(max_units <= 32, "reported step units must stay within 32, got {max_units}");
    assert!(max_actual_members <= 32, "actual emitted members per step must stay within 32, got {max_actual_members}");
    assert!(max_bytes <= 64 * 1024);
    assert!(net_record_headers >= 4, "expected active, ambiguous, merged-retired and removed-retired records, got {net_record_headers}");
    assert!(history_chunks >= 6, "80 ambiguous branches + 80 retired successors must stream in >= 6 chunks, got {history_chunks}");
    assert_eq!(emitted_history_ids.len(), ambiguous_branches.len() + retired_successors.len());
    let mut expected_ids = ambiguous_branches;
    expected_ids.extend(retired_successors);
    assert_eq!(emitted_history_ids, expected_ids);

    let text: std::collections::BTreeMap<_, _> = docs.into_iter().map(|(path, bytes)| (path, String::from_utf8(bytes).unwrap())).collect();
    let raw = worker::execute(&header, &serde_json::to_string(&text).unwrap()).unwrap();
    let actual = job.worker_response(&raw).unwrap().unwrap();
    assert_eq!(actual, expected);
}

/// Large board setups (> 32 layers and strata) stream in budgeted slices, and hierarchical labels
/// with many `imported_aliases` do not inflate step cost or embed aliases on the wire.
#[test]
fn worker_upload_streams_setup_and_strips_sheet_label_imported_aliases() {
    let mut s = routed_fixture();
    let old_front = copper_layers(&s)[0];
    let line = view(&s).ratsnest().unwrap().lines[0].clone();
    let (from, to) = (line.from.position, line.to.position);
    let y = from.y_nm.max(to.y_nm) + 2_000_000;
    route(&mut s, old_front, &[from, Point { x_nm: from.x_nm, y_nm: y }, Point { x_nm: to.x_nm, y_nm: y }, to]).unwrap();
    let pad = format!("{}:{}", line.from.footprint, line.from.pad.number.as_str());

    let mut setup = crate::board::setup::BoardSetup::new_board_draft(20).unwrap();
    let mut extra = 0usize;
    while setup.layers().len() < 40 {
        extra += 1;
        setup = setup.with_added_technical_layer(format!("User {extra}"), LayerPurpose::User, None).unwrap();
    }
    let new_front =
        setup.layers().iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(crate::board::setup::Side::Front)).unwrap().id;
    assert!(setup.layers().len() >= 40);
    assert!(setup.stackup().strata.len() >= 39);

    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(old_front, Some(300_000))])]));
    let mut project = (*s.snapshot().unwrap()).clone();
    {
        let board = Arc::make_mut(&mut project.board);
        board.setup = Some(setup);
        for track in &mut board.tracks {
            if track.layer == old_front {
                track.layer = new_front;
            }
        }
        for prof in &mut board.impedance_profiles {
            for row in &mut prof.layers {
                if row.signal == old_front {
                    row.signal = new_front;
                }
            }
        }
        board.baseline = None;
    }
    project.named_graph = Arc::default();
    {
        let sheet = &mut Arc::make_mut(&mut project.sheets)[0];
        sheet.connectivity = Arc::default();
        let labels = Arc::make_mut(&mut sheet.labels);
        for i in 0..40u64 {
            let aliases: Vec<u64> = (1..=64u64).map(|k| 10_000 + i * 100 + k).collect();
            labels.push(crate::hierarchy::Label {
                id: 500 + i,
                name: format!("PORT_{i}"),
                direction: crate::hierarchy::Direction::Input,
                at: Point { x_nm: 50_000_000 + (i as i64) * 1_270_000, y_nm: 50_000_000 },
                orientation: None,
                imported_aliases: aliases,
                slot: i as u8,
                parent_pin: None,
            });
        }
    }
    s.open_snapshot(Arc::new(project));

    let params = json!({"bindings":[{"copper":pad,"profile":PROFILE}]});
    let expected = s.execute(CHECK_WIDTHS, &params).unwrap();
    let job = s.prepare_impedance_width_check(&params).unwrap();
    let (header, mut upload) = job.worker_upload();
    let mut docs = std::collections::BTreeMap::<String, Vec<u8>>::new();
    let mut steps = 0usize;
    let mut max_units = 0usize;
    let mut max_actual_members = 0usize;
    let mut max_bytes = 0usize;
    let mut setup_layer_chunks = 0usize;
    let mut setup_strata_chunks = 0usize;
    let mut sheet_label_count = 0usize;
    let mut carry = String::new();
    loop {
        steps += 1;
        let mut step_bytes = Vec::new();
        let done = upload
            .step(|path, bytes| {
                max_bytes = max_bytes.max(bytes.len());
                step_bytes.extend_from_slice(bytes);
                docs.entry(path.to_owned()).or_default().extend_from_slice(bytes);
                Ok(())
            })
            .unwrap();
        assert!(upload.last_step_units() > 0 || !step_bytes.is_empty() || done);
        max_units = max_units.max(upload.last_step_units());
        carry.push_str(std::str::from_utf8(&step_bytes).unwrap());
        let mut step_actual = 0usize;
        while let Some(pos) = carry.find('\n') {
            let line = carry[..pos].to_owned();
            carry.drain(..=pos);
            if line.is_empty() {
                continue;
            }
            let record: Value = serde_json::from_str(&line).unwrap();
            if let Some(hdr) = record.get("Header") {
                assert!(hdr.get("setup").is_none(), "Header must not embed whole BoardSetup");
            }
            if let Some(layers) = record.get("SetupLayers").and_then(Value::as_array) {
                setup_layer_chunks += 1;
                assert!(!layers.is_empty() && layers.len() <= 32);
            }
            if let Some(strata) = record.get("SetupStrata").and_then(Value::as_array) {
                setup_strata_chunks += 1;
                assert!(!strata.is_empty() && strata.len() <= 32);
            }
            if let Some(label) = record.get("SheetLabel") {
                sheet_label_count += 1;
                assert!(
                    label.get("imported_aliases").is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)),
                    "SheetLabel on the wire must not carry imported_aliases"
                );
            }
            step_actual += wire_record_actual_members(&record);
        }
        assert!(step_actual <= 32, "step {steps} emitted {step_actual} actual members, exceeding 32");
        max_actual_members = max_actual_members.max(step_actual);
        if done {
            break;
        }
    }
    assert!(carry.is_empty());
    assert!(max_units <= 32);
    assert!(max_actual_members <= 32);
    assert!(max_bytes <= 64 * 1024);
    assert!(setup_layer_chunks >= 2, "40 setup layers must stream across >= 2 chunks, got {setup_layer_chunks}");
    assert!(setup_strata_chunks >= 2, "39 stackup strata must stream across >= 2 chunks, got {setup_strata_chunks}");
    assert_eq!(sheet_label_count, 40);

    let text: std::collections::BTreeMap<_, _> = docs.into_iter().map(|(path, bytes)| (path, String::from_utf8(bytes).unwrap())).collect();
    let raw = worker::execute(&header, &serde_json::to_string(&text).unwrap()).unwrap();
    let actual = job.worker_response(&raw).unwrap().unwrap();
    assert_eq!(actual, expected);
}

/// Format-1 baseline unnamed net parity when a part is renamed after baseline acceptance:
/// both headless and browser worker report the accepted baseline reference, not the live rename.
#[test]
fn worker_matches_headless_on_format_1_baseline_after_component_rename() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let accepted_baseline = s.project().unwrap().board.baseline.clone().unwrap();
    let unnamed =
        view(&s).ratsnest().unwrap().lines.into_iter().find(|line| accepted_baseline.net_name(line.net).as_deref() != Some("ACCEPTED")).unwrap();
    let (from, to) = (unnamed.from.position, unnamed.to.position);
    let y = from.y_nm.max(to.y_nm) + 2_000_000;
    route(&mut s, front, &[from, Point { x_nm: from.x_nm, y_nm: y }, Point { x_nm: to.x_nm, y_nm: y }, to]).unwrap();
    let pad = format!("{}:{}", unnamed.from.footprint, unnamed.from.pad.number.as_str());
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));

    let mut project = (*s.snapshot().unwrap()).clone();
    let (lowest_component, expected_net) = {
        let board = Arc::make_mut(&mut project.board);
        let baseline = Arc::make_mut(board.baseline.as_mut().unwrap());
        baseline.format = crate::board::update::FORMAT.into();
        let net = &mut baseline.nets[unnamed.net];
        net.display_name = None;
        net.names.clear();
        let lowest = net.terminals.iter().min_by_key(|k| (k.component, k.terminal.len(), &k.terminal)).unwrap().clone();
        let accepted_ref = baseline.components[&lowest.component].reference.clone();
        let expected_net = format!("{accepted_ref}.{}", lowest.terminal);
        for fp in &mut board.footprints {
            if fp.component == lowest.component {
                fp.board_reference = Some("R99".into());
            }
        }
        (lowest.component, expected_net)
    };
    if let Some(part) = Arc::make_mut(&mut project.components).get_mut(&lowest_component) {
        part.reference = "R99".into();
    }
    s.open_snapshot(Arc::new(project));

    let params = json!({"bindings":[{"copper":pad,"profile":PROFILE}]});
    let expected = s.execute(CHECK_WIDTHS, &params).unwrap();
    assert_eq!(expected["impedance_width_check"]["bindings"][0]["net"], expected_net);
    assert!(!expected_net.starts_with("R99."));

    let job = s.prepare_impedance_width_check(&params).unwrap();
    let (_, _, _, _, _, actual) = run_worker_upload(&job);
    assert_eq!(actual.unwrap(), expected);
}

/// Format-1 baseline unnamed net parity when the net's lowest-ID component is not placed:
/// both headless and browser worker report the accepted baseline reference instead of
/// falling back to `Unresolved net`.
#[test]
fn worker_matches_headless_on_format_1_baseline_with_unplaced_lowest_id_component() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let accepted_baseline = s.project().unwrap().board.baseline.clone().unwrap();
    let unnamed =
        view(&s).ratsnest().unwrap().lines.into_iter().find(|line| accepted_baseline.net_name(line.net).as_deref() != Some("ACCEPTED")).unwrap();
    let (lowest_comp, expected_net, other_pad_pos, other_pad_addr) = {
        let net = &accepted_baseline.nets[unnamed.net];
        let lowest = net.terminals.iter().min_by_key(|k| (k.component, k.terminal.len(), &k.terminal)).unwrap();
        let accepted_ref = accepted_baseline.components[&lowest.component].reference.clone();
        let expected_net = format!("{accepted_ref}.{}", lowest.terminal);
        let from_comp = view(&s).footprint_part(&unnamed.from.footprint).unwrap();
        let other = if from_comp == lowest.component { &unnamed.to } else { &unnamed.from };
        (lowest.component, expected_net, other.position, format!("{}:{}", other.footprint, other.pad.number.as_str()))
    };
    let stub_end = Point { x_nm: other_pad_pos.x_nm, y_nm: other_pad_pos.y_nm + 2_000_000 };
    route(&mut s, front, &[other_pad_pos, stub_end]).unwrap();
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));

    let mut project = (*s.snapshot().unwrap()).clone();
    {
        let board = Arc::make_mut(&mut project.board);
        let baseline = Arc::make_mut(board.baseline.as_mut().unwrap());
        baseline.format = crate::board::update::FORMAT.into();
        let net = &mut baseline.nets[unnamed.net];
        net.display_name = None;
        net.names.clear();
        board.footprints.retain(|fp| fp.component != lowest_comp);
        board.by_component.clear();
        for (idx, fp) in board.footprints.iter().enumerate() {
            if fp.component != 0 {
                board.by_component.insert(fp.component, idx);
            }
        }
    }
    s.open_snapshot(Arc::new(project));

    let params = json!({"bindings":[{"copper":other_pad_addr,"profile":PROFILE}]});
    let expected = s.execute(CHECK_WIDTHS, &params).unwrap();
    assert_eq!(expected["impedance_width_check"]["bindings"][0]["net"], expected_net);
    assert_ne!(expected_net, "Unresolved net");

    let job = s.prepare_impedance_width_check(&params).unwrap();
    let (_, _, _, _, _, actual) = run_worker_upload(&job);
    assert_eq!(actual.unwrap(), expected);
}

/// Complete stackup thicknesses, tolerances, thickness basis and finished board thickness
/// stream to the browser worker so boards with supported post-machined non-plated holes or
/// machined plated pads match headless execution instead of failing with `Unavailable`.
#[test]
fn worker_matches_headless_with_post_machined_npth_and_plated_pad() {
    use crate::board::definition::{CircularNpth, CopperBinding};
    use crate::board::post_machining::Operation;
    use crate::board::setup::{Stratum, ThicknessBasis};
    use crate::board::user_artwork::LocalSide;

    let with_complete_stackup = |s: &mut Session| {
        let mut project = (*s.snapshot().unwrap()).clone();
        let board = Arc::make_mut(&mut project.board);
        let setup = board.setup.as_ref().unwrap();
        let mut stack = setup.stackup().clone();
        for stratum in &mut stack.strata {
            match stratum {
                Stratum::Copper { thickness_nm, thickness_basis, thickness_tolerance_nm, .. } => {
                    *thickness_nm = Some(35_000);
                    *thickness_basis = Some(ThicknessBasis::Minimum);
                    *thickness_tolerance_nm = None;
                }
                Stratum::Dielectric { thickness_nm, thickness_tolerance_nm, .. } => {
                    *thickness_nm = Some(930_000);
                    *thickness_tolerance_nm = Some(30_000);
                }
            }
        }
        stack.finished_thickness_nm = Some(1_000_000);
        stack.finished_thickness_tolerance_nm = Some(50_000);
        stack.declared_minimum_thickness_nm = Some(950_000);
        board.setup = Some(setup.with_physical_stackup(stack, setup.materials().to_vec()).unwrap());
        project
    };

    // Case 1: machined non-plated hole (counterbore).
    let (mut s_npth, front, _, pad, _, _) = routed();
    set_profiles(&mut s_npth, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let mut project = with_complete_stackup(&mut s_npth);
    {
        let board = Arc::make_mut(&mut project.board);
        let key = board.footprints()[0].key().unwrap();
        let def = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        def.non_plated_holes.push(CircularNpth {
            center: Point { x_nm: 3_000_000, y_nm: 3_000_000 },
            diameter_nm: 400_000,
            machining: vec![Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 800_000, depth_nm: 200_000 }],
            finished_hole: None,
        });
    }
    s_npth.open_snapshot(Arc::new(project));
    let params = json!({"bindings":[{"copper":pad,"profile":PROFILE}]});
    let expected = s_npth.execute(CHECK_WIDTHS, &params).unwrap();
    let job = s_npth.prepare_impedance_width_check(&params).unwrap();
    let (_, _, _, _, _, actual) = run_worker_upload(&job);
    assert_eq!(actual.unwrap(), expected);

    // Case 2: machined plated pad (counterbore shallower than finished copper minimum).
    let (mut s_pth, front, _, pad, _, _) = routed();
    set_profiles(&mut s_pth, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let mut project = with_complete_stackup(&mut s_pth);
    {
        let board = Arc::make_mut(&mut project.board);
        let key = board.footprints()[0].key().unwrap();
        let def = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        let p = &mut def.pads[0];
        p.copper = CopperBinding::AllCopper;
        p.drill_nm = Some(200_000);
        p.machining = vec![Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 300_000, depth_nm: 20_000 }];
    }
    s_pth.open_snapshot(Arc::new(project));
    let params = json!({"bindings":[{"copper":pad,"profile":PROFILE}]});
    let expected = s_pth.execute(CHECK_WIDTHS, &params).unwrap();
    let job = s_pth.prepare_impedance_width_check(&params).unwrap();
    let (_, _, _, _, _, actual) = run_worker_upload(&job);
    assert_eq!(actual.unwrap(), expected);
}

/// Unbaselined boards with `${...}` net names resolve identically in headless and browser worker
/// across project parameters, sheet parameters, power symbols, and `${RAIL}` joining literal `VCC`.
#[test]
fn worker_matches_headless_on_unbaselined_variable_net_names() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let sheet = s.project().unwrap().sheet_target();

    // Ensure the sheet has paper so sheet parameters can be set via the command path.
    if s.project().unwrap().page().is_none() {
        let rev = s.revision();
        s.apply(crate::sheets::page::SET_PAGE, &json!({"sheet":sheet.id(),"paper":"a4","orientation":"landscape","expected_revision":rev})).unwrap();
    }
    let rev = s.revision();
    s.apply(crate::parameters::SET, &json!({"scope":"project","name":"RAIL","value":"VCC","expected_revision":rev})).unwrap();
    let rev = s.revision();
    s.apply(crate::parameters::SET, &json!({"scope":"project","name":"PWR_RAIL","value":"VDD_3V3","expected_revision":rev})).unwrap();
    let rev = s.revision();
    s.apply(crate::parameters::SET, &json!({"scope":"sheet","sheet":sheet.id(),"name":"Title","value":"DATA_0","expected_revision":rev})).unwrap();

    // Place a power symbol whose value uses `${PWR_RAIL}` on a fresh net wired to R3:2.
    let pwr_def = s.libraries().latest_symbol("power", "vcc").unwrap();
    let pwr_at = Point { x_nm: 80_000_000, y_nm: 80_000_000 };
    let rev = s.revision();
    s.apply(
        crate::PLACE_SYMBOL,
        &json!({
            "sheet": sheet.id(),
            "library": "power",
            "definition": "vcc",
            "definition_revision": pwr_def.revision(),
            "definition_digest": crate::library::sources::symbol_digest(&pwr_def).unwrap(),
            "x_nm": pwr_at.x_nm,
            "y_nm": pwr_at.y_nm,
            "expected_revision": rev
        }),
    )
    .unwrap();
    let pwr_sym = s.project().unwrap().symbols().last().unwrap();
    let pwr_id = pwr_sym.id();
    let pwr_ref = s.project().unwrap().reference(pwr_sym);
    let rev = s.revision();
    s.apply(crate::SET_SYMBOL_FIELDS, &json!({"sheet":sheet.id(),"symbol":pwr_id,"reference":pwr_ref,"value":"${PWR_RAIL}","expected_revision":rev}))
        .unwrap();

    // Drop the baseline so connectivity and display names come from the schematic + parameters,
    // and set up labels exercising:
    //  - `${RAIL}` (project param -> VCC) joining literal `VCC` on the first two resistors' pin 1
    //  - `${TITLE}` (sheet param -> DATA_0) on the first two resistors' pin 2
    //  - `${PWR_RAIL}` (power symbol -> VDD_3V3) wired to the third resistor's pin 2
    let symbols: Vec<_> =
        s.project().unwrap().symbols().iter().map(|sym| (sym.ordinal, sym.terminals()[0], sym.terminals().get(1).copied())).collect();
    let r1_p1_at = s.project().unwrap().terminal_position(symbols[0].1).unwrap();
    let r1_p2_at = s.project().unwrap().terminal_position(symbols[0].2.unwrap()).unwrap();
    let r2_p1_at = s.project().unwrap().terminal_position(symbols[1].1).unwrap();
    let r2_p2_at = s.project().unwrap().terminal_position(symbols[1].2.unwrap()).unwrap();

    // Disconnect the original wires on sheet 0 and attach clean labels + power wire so each net
    // is defined by its variable label/power symbol.
    let mut project = (*s.snapshot().unwrap()).clone();
    {
        let pwr_term = project.sheets[0].symbols.last().unwrap().terminals()[0];
        let r3_p2 = symbols[2].2.unwrap();
        let sheet_rec = &mut Arc::make_mut(&mut project.sheets)[0];
        Arc::make_mut(&mut sheet_rec.wires).clear();
        Arc::make_mut(&mut sheet_rec.wires).push(crate::schematic::Wire {
            ordinal: 900,
            endpoints: [crate::schematic::WireEndpoint::Terminal(r3_p2), crate::schematic::WireEndpoint::Terminal(pwr_term)],
            bends: None,
            locked: false,
        });
        let net_labels = Arc::make_mut(&mut sheet_rec.net_labels);
        net_labels.clear();
        net_labels.push(crate::net_labels::Label {
            id: 901,
            name: "${RAIL}".into(),
            style: crate::net_labels::Style::Local,
            shape: None,
            at: r1_p1_at,
            rotation: 0,
            text: None,
        });
        net_labels.push(crate::net_labels::Label {
            id: 902,
            name: "VCC".into(),
            style: crate::net_labels::Style::Local,
            shape: None,
            at: r2_p1_at,
            rotation: 0,
            text: None,
        });
        net_labels.push(crate::net_labels::Label {
            id: 903,
            name: "${TITLE}".into(),
            style: crate::net_labels::Style::Local,
            shape: None,
            at: r2_p2_at,
            rotation: 0,
            text: None,
        });
        net_labels.push(crate::net_labels::Label {
            id: 904,
            name: "${TITLE}".into(),
            style: crate::net_labels::Style::Local,
            shape: None,
            at: r1_p2_at,
            rotation: 0,
            text: None,
        });
        sheet_rec.connectivity = Arc::default();
    }
    Arc::make_mut(&mut project.board).baseline = None;
    project.named_graph = Arc::default();
    project.net_registry = Arc::default();
    project.net_records_proof = Default::default();
    s.open_snapshot(Arc::new(project));

    // Route the joined `${RAIL}` <-> `VCC` net between R1:1 and R2:1, plus stubs on DATA_0 and VDD_3V3.
    let footprints: Vec<_> = view(&s).footprints().collect();
    let pad_pos = |fp_idx: usize, num: &str| {
        let fp = &footprints[fp_idx];
        let pad = fp.pads.iter().find(|p| p.number == num).unwrap();
        (pad.center, format!("{}:{}", fp.id, pad.number))
    };
    // ratsnest::tests::fixture maps terminal 1 to pad 2 and terminal 2 to pad 1.
    let (r1_1_pos, r1_1_addr) = pad_pos(0, "2");
    let (r2_1_pos, _) = pad_pos(1, "2");
    let (r2_2_pos, r2_2_addr) = pad_pos(1, "1");
    let (r3_2_pos, r3_2_addr) = pad_pos(2, "1");
    let y_join = r1_1_pos.y_nm.max(r2_1_pos.y_nm) + 2_000_000;
    route(&mut s, front, &[r1_1_pos, Point { x_nm: r1_1_pos.x_nm, y_nm: y_join }, Point { x_nm: r2_1_pos.x_nm, y_nm: y_join }, r2_1_pos]).unwrap();
    route(&mut s, front, &[r2_2_pos, Point { x_nm: r2_2_pos.x_nm, y_nm: r2_2_pos.y_nm - 2_000_000 }]).unwrap();
    route(&mut s, front, &[r3_2_pos, Point { x_nm: r3_2_pos.x_nm, y_nm: r3_2_pos.y_nm - 2_000_000 }]).unwrap();

    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));
    let params = json!({"bindings":[
        {"copper":r1_1_addr,"profile":PROFILE},
        {"copper":r2_2_addr,"profile":PROFILE},
        {"copper":r3_2_addr,"profile":PROFILE}
    ]});
    let expected = s.execute(CHECK_WIDTHS, &params).unwrap();
    let bindings = expected["impedance_width_check"]["bindings"].as_array().unwrap();
    assert_eq!(bindings[0]["net"], "VCC");
    assert_eq!(bindings[1]["net"], "DATA_0");
    assert_eq!(bindings[2]["net"], "VDD_3V3");

    let job = s.prepare_impedance_width_check(&params).unwrap();
    let (_, _, _, _, _, actual) = run_worker_upload(&job);
    assert_eq!(actual.unwrap(), expected);
}

/// Pad-stack copper overrides emit one override per record and charge nested polygon/compound
/// point weight against the step budget, isolating heavy compound lands (> 32 points) in their
/// own step while matching headless execution.
#[test]
fn worker_upload_bounds_compound_pad_stack_overrides() {
    use crate::board::compound_pad::{Anchor, CompoundPad, Primitive};
    use crate::board::definition::PadShape;
    use crate::board::padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack};

    let (mut s, front, _, pad, _, _) = routed();
    set_profiles(&mut s, json!([profile(PROFILE, "SE50", &[(front, Some(300_000))])]));

    let mut project = (*s.snapshot().unwrap()).clone();
    {
        let board = Arc::make_mut(&mut project.board);
        let key = board.footprints()[0].key().unwrap();
        let def = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        let ring = |radius: i64, sides: usize| -> Vec<Point> {
            (0..sides)
                .map(|i| {
                    let angle = std::f64::consts::TAU * (i as f64) / (sides as f64);
                    Point { x_nm: (radius as f64 * angle.cos()).round() as i64, y_nm: (radius as f64 * angle.sin()).round() as i64 }
                })
                .collect()
        };
        let heavy_compound = PadShape::Compound {
            geometry: Arc::new(CompoundPad {
                anchor: Anchor::Rectangle,
                primitives: (0..4).map(|k| Primitive::Polygon { points: ring(200_000 + k * 20_000, 16), stroke_nm: 0, filled: true }).collect(),
            }),
            offset_nm: 0,
            paste_anchor_height_nm: None,
        };
        let land = OffsetLand {
            geometry: LandGeometry { width_nm: 400_000, height_nm: 400_000, rotation: 0, shape: heavy_compound, corner_radius_nm: 0 },
            offset: Point { x_nm: 0, y_nm: 0 },
        };
        def.pads[0].pad_stack = Some(Box::new(PadStack {
            copper: vec![
                CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land: land.clone() } },
                CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Shape { land: land.clone() } },
            ],
            mounting_mask: Some(LayerFeature::Shape { land: land.clone() }),
            opposite_mask: Some(LayerFeature::Shape { land }),
            ..PadStack::default()
        }));
    }
    s.open_snapshot(Arc::new(project));

    let params = json!({"bindings":[{"copper":pad,"profile":PROFILE}]});
    let expected = s.execute(CHECK_WIDTHS, &params).unwrap();
    let job = s.prepare_impedance_width_check(&params).unwrap();
    let (header, mut upload) = job.worker_upload();
    let mut docs = std::collections::BTreeMap::<String, Vec<u8>>::new();
    let mut carry = String::new();
    let mut pad_stack_records = 0usize;
    let mut heavy_steps = 0usize;
    loop {
        let mut step_bytes = Vec::new();
        let done = upload
            .step(|path, bytes| {
                assert!(bytes.len() <= 64 * 1024);
                step_bytes.extend_from_slice(bytes);
                docs.entry(path.to_owned()).or_default().extend_from_slice(bytes);
                Ok(())
            })
            .unwrap();
        assert!(upload.last_step_units() <= 32);
        carry.push_str(std::str::from_utf8(&step_bytes).unwrap());
        let mut step_records = 0usize;
        let mut step_actual = 0usize;
        while let Some(pos) = carry.find('\n') {
            let line = carry[..pos].to_owned();
            carry.drain(..=pos);
            if line.is_empty() {
                continue;
            }
            let record: Value = serde_json::from_str(&line).unwrap();
            if let Some(copper) = record.get("FootprintDefPadStack").and_then(|chunk| chunk.get("Copper")) {
                pad_stack_records += 1;
                assert!(copper.is_object(), "pad-stack copper override must emit one item per record");
            }
            step_records += 1;
            step_actual += wire_record_actual_members(&record);
        }
        if step_actual > 32 {
            assert_eq!(step_records, 1, "a heavy atomic land (> 32 points) must occupy its step alone, got {step_records} records");
            assert!(step_actual <= 4096, "single atomic land exceeded schema ceiling 4096: {step_actual}");
            heavy_steps += 1;
        }
        if done {
            break;
        }
    }
    assert!(carry.is_empty());
    assert_eq!(pad_stack_records, 2);
    assert_eq!(heavy_steps, 4);
    let text: std::collections::BTreeMap<_, _> = docs.into_iter().map(|(path, bytes)| (path, String::from_utf8(bytes).unwrap())).collect();
    let raw = worker::execute(&header, &serde_json::to_string(&text).unwrap()).unwrap();
    let actual = job.worker_response(&raw).unwrap().unwrap();
    assert_eq!(actual, expected);
}
