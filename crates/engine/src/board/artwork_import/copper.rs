//! Build and check all imported copper together, before publishing a single history entry.
use super::*;
use crate::board::{
    clearance::BoardGeometry,
    drc::{Kind, Violation},
    fill,
    geometry::Contour as CopperContour,
    local_nets::{LocalNets, Row},
    track, zones,
};
use pcbcraft_geometry::planar::{Edge, Operation, Regions};
use std::sync::Arc;

pub(super) fn validate_net(project: &Project, net: Option<Uuid>) -> Result<(), CommandError> {
    if let Some(net) = net
        && (project.zone_net_state(net) != "active" || !project.accepted_net_memberships().ids.contains_key(&net))
    {
        return Err(invalid("Choose an active persistent board net from inspection."));
    }
    Ok(())
}

pub(super) fn plan(
    project: &Project,
    view: BoardView<'_>,
    options: &Options,
    parsed: &Parsed,
    rings: &[Ring],
    notes: &BTreeMap<String, usize>,
) -> Result<Plan, CommandError> {
    let points: Vec<_> = rings.iter().flat_map(|ring| ring.points.iter().copied()).collect();
    if points.is_empty() {
        return Err(invalid("No copper geometry remains at board resolution."));
    }
    let (min, max) = bounds(&points);
    let (closed, open): (Vec<_>, Vec<_>) = rings.iter().partition(|ring| ring.closed);
    let slices: Vec<_> = closed.iter().map(|ring: &&Ring| ring.points.as_slice()).collect();
    if slices.iter().map(|r| r.len()).sum::<usize>() > zones::MAX_TOTAL_POINTS {
        return Err(invalid("Too many zone vertices; increase tolerance_nm."));
    }
    if let Some(contact) = first_contact(&slices)? {
        return Err(invalid(contact_reason(&closed, contact)));
    }
    let mut next = project.clone();
    // Candidate checks may populate a fill slot. Never displace the live board's cache in a preview.
    next.board_fill = Arc::default();
    let board = Arc::make_mut(&mut next.board);
    let mut assignments = board.local_nets.rows().to_vec();
    let mut tracks = Vec::new();
    let mut pours = Vec::new();
    let mut track_ids = Vec::new();
    let mut zone_ids = Vec::new();
    for ring in open {
        let width_nm = options.stroke_nm.ok_or_else(|| invalid("`stroke_nm` is required for open copper tracks."))?;
        if board.tracks.len() + ring.points.len() - 1 > track::MAX_TRACKS {
            return Err(invalid("Too many imported track segments; increase tolerance_nm."));
        }
        tracks.push(json!({"points":ring.points,"width_nm":width_nm}));
        for pair in ring.points.windows(2) {
            let id = crate::fresh_id()?;
            board.tracks.push(track::Track { id, locked: false, layer: options.layer, width_nm, start: pair[0], end: pair[1] });
            track_ids.push(id);
            if let Some(net) = options.net {
                assignments.push(Row::Track { object: id, net });
            }
        }
    }
    track::validate(project, &mut board.tracks, &mut board.vias).map_err(invalid)?;
    if options.net.is_some() && !track_ids.is_empty() {
        board.local_nets = Arc::new(LocalNets::from_rows(assignments, board).map_err(invalid)?);
    }
    for group in closed.chunk_by(|a, b| a.shape == b.shape) {
        let group_slices: Vec<_> = group.iter().map(|ring| ring.points.as_slice()).collect();
        let rule = parsed.shapes[group[0].shape].fill_rule;
        for (outer, holes) in regions(&group_slices, rule).0 {
            let id = crate::fresh_id()?;
            let zone = zones::Zone {
                id,
                layers: vec![options.layer],
                net: options.net.unwrap_or(id),
                points: group_slices[outer].to_vec(),
                holes: holes.into_iter().map(|i| group_slices[i].to_vec()).collect(),
                options: zones::Options { connection: zones::Connection::Solid, ..Default::default() },
                outline_tie: None,
            };
            pours.push(json!({"points":zone.points,"holes":zone.holes}));
            zone_ids.push(id);
            board.zones.push(zone);
        }
    }
    board.zones.sort_by_key(|zone| zone.id);
    zones::validate(&next).map_err(invalid)?;
    let candidate = next.board_view(view.target).ok_or_else(|| invalid("Board unavailable"))?;
    let mut baseline = project.clone();
    baseline.board_fill = Arc::default();
    let before = baseline.board_view(view.target).ok_or_else(|| invalid("Board unavailable"))?;
    let conflicts = conflicts(before, candidate, &track_ids, options.net, &zone_ids, points[0])?;
    // Keep the session's explicit Pour/Unfill authority; the scratch cache was only for safety checks.
    next.board_fill = project.board_fill.clone();
    if !options.dry_run
        && let Some(issue) = conflicts.first()
    {
        return Err(invalid(format!("Copper import refused: {} at {}. Use dry_run to inspect the preview.", issue["message"], issue["at"])));
    }
    let mut report = source_report(options, parsed, notes);
    report["net"] = json!(options.net);
    report["bounds"] = json!({"min": min, "max": max});
    report["tracks"] = Value::Array(tracks);
    report["zones"] = Value::Array(pours);
    report["conflicts"] = Value::Array(conflicts);
    if !options.dry_run {
        report["track_ids"] = json!(track_ids);
        report["zone_ids"] = json!(zone_ids);
    }
    Ok(Plan { next: Some(next), created: Vec::new(), report })
}

/// Compare with the original to tolerate unrelated existing findings. A truncated DRC
/// cannot establish safety. Also reject a pour that the fill engine would silently clip
/// around foreign copper, a keepout or a board edge instead of reproducing the logo.
fn conflicts(
    before: BoardView<'_>,
    after: BoardView<'_>,
    tracks: &[Uuid],
    net: Option<Uuid>,
    zones: &[Uuid],
    at: Point,
) -> Result<Vec<Value>, CommandError> {
    let mut conflicts = Vec::new();
    let old = before.check_design(before.effective_rules().values);
    let new = after.check_design(after.effective_rules().values);
    if new.total > new.violations.len() {
        conflicts.push(json!({"at":at,"message":"Too many DRC findings to verify imported copper"}));
    }
    let mut findings = Vec::new();
    for issue in new.violations {
        let incomplete = matches!(
            issue.kind,
            Kind::UnsupportedGeometry
                | Kind::UnsupportedNetClasses
                | Kind::NetClassConflict
                | Kind::ZoneFillUnavailable
                | Kind::ParallelRunUnavailable
        );
        if incomplete
            || (!matches!(issue.kind, Kind::Unconnected | Kind::UnconnectedUnavailable | Kind::NoOutline) && !old.violations.contains(&issue))
        {
            findings.push(issue);
        }
    }
    if !tracks.is_empty() && findings.iter().any(|issue| issue.kind == Kind::Short) {
        locate_shorts(before, after, tracks, net, &mut findings)?;
    }
    if findings.iter().any(|issue| issue.clearance.is_some()) {
        locate_clearances(after, &mut findings)?;
    }
    // Fresh IDs can change DRC's tie order. Order by the corrected locations instead.
    findings.sort_by_key(|issue| (issue.kind != Kind::Short, issue.kind, issue.at.x_nm, issue.at.y_nm));
    conflicts.extend(findings.into_iter().map(|issue| json!(issue)));
    if !zones.is_empty() && conflicts.is_empty() {
        let fill = after.filled_zones().unwrap_or_else(|| fill::compute(after)).map_err(invalid)?;
        // Follow the preview's placement order, not the board's random UUID order.
        for id in zones {
            let index = after.zones().binary_search_by_key(id, |zone| zone.id).map_err(|_| invalid("Imported zone unavailable"))?;
            let zone = &after.zones()[index];
            let mut missing = fill::zone_material(zone).map_err(invalid)?;
            if let Some(pour) = fill.zones.iter().find(|z| z.id == zone.id) {
                for island in &pour.islands {
                    missing = missing.boolean(&island.region, Operation::Difference).map_err(|e| invalid(e.to_string()))?;
                }
            }
            if let Some(at) = clip_witness(&missing) {
                conflicts.push(json!({"at":at,"message":"Copper clearance or board boundary would clip the filled artwork"}));
            }
        }
    }
    Ok(conflicts)
}

/// Compare the original DRC markers first, then replace arc midpoints and material anchors
/// with the measured gap for the candidate's pairwise clearance findings.
fn locate_clearances(after: BoardView<'_>, findings: &mut [Violation]) -> Result<(), CommandError> {
    let geometry = BoardGeometry::try_with_arcs(after).map_err(invalid)?;
    let mut by_name = BTreeMap::<&str, Vec<&crate::board::clearance::Object>>::new();
    for item in &geometry.items {
        by_name.entry(item.name.as_str()).or_default().push(item);
    }
    for issue in findings.iter_mut() {
        let Some(measurement) = issue.clearance else { continue };
        let [first, second] = issue.items.as_slice() else { continue };
        let (Some(first_items), Some(second_items)) = (by_name.get(first.as_str()), by_name.get(second.as_str())) else { continue };
        let mut best: Option<(bool, f64, &CopperContour, &CopperContour)> = None;
        for &a in first_items {
            for &b in second_items {
                if (a.mechanical && b.mechanical) || !a.layers.iter().any(|layer| b.layers.contains(layer)) {
                    continue;
                }
                let gap = a.contour.clearance_gap(&b.contour, a.contour.gap(&b.contour), measurement.required_nm as f64);
                let exact = gap.to_bits() == measurement.gap_nm_bits;
                let better = match best {
                    None => true,
                    Some((best_exact, best_gap, ..)) => (exact && !best_exact) || (exact == best_exact && gap.total_cmp(&best_gap).is_lt()),
                };
                if better {
                    best = Some((exact, gap, &a.contour, &b.contour));
                }
            }
        }
        let Some((_, gap, a, b)) = best else { continue };
        // Equal-distance projections prefer the first contour. Order straight tracks by
        // their endpoints, not the fresh UUIDs that DRC uses to sort the two names.
        let key = |c: &CopperContour| c.track_centerline().map(|line| line.map(|p| (p.x_nm, p.y_nm)));
        let (a, b) = if key(a) <= key(b) { (a, b) } else { (b, a) };
        // A boundary midpoint can fall outside the narrower object on deep overlap.
        let witness = if gap <= 0. { a.track_contact_point(b).or_else(|| b.track_contact_point(a)) } else { a.nearest_boundary_midpoint(b) };
        if let Some(point) = witness {
            issue.at = point;
        }
    }
    Ok(())
}

/// DRC reports one representative item per shorted island, not necessarily the contact.
/// Query the original copper: after the join, both sides already carry the conflicting nets.
/// Follow DXF segment order rather than the fresh UUID order used to store the tracks.
fn locate_shorts(
    before: BoardView<'_>,
    after: BoardView<'_>,
    tracks: &[Uuid],
    net: Option<Uuid>,
    findings: &mut [Violation],
) -> Result<(), CommandError> {
    let geometry = BoardGeometry::try_with_arcs(before).map_err(invalid)?;
    let assigned = net.and_then(|id| before.project().accepted_net_memberships().ids.get(&id).copied());
    let order: BTreeMap<_, _> = tracks.iter().enumerate().map(|(i, id)| (id.to_string(), i)).collect();
    for issue in findings.iter_mut().filter(|issue| issue.kind == Kind::Short) {
        let mut segments: Vec<_> = issue.items.iter().filter_map(|id| order.get(id).copied()).collect();
        segments.sort_unstable();
        let mut connected = assigned;
        let mut contact = None;
        'island: for index in segments {
            let Ok(i) = after.tracks().binary_search_by_key(&tracks[index], |track| track.id) else { continue };
            let track = &after.tracks()[i];
            let path = CopperContour::capsule(track.start, track.end, track.width_nm as f64 / 2.);
            for candidate in geometry.candidates_near(path.bounds(), 1., &[track.layer]) {
                let other = &geometry.items[candidate];
                if other.mechanical || issue.items.binary_search(&other.name).is_err() || !path.touches(&other.contour) {
                    continue;
                }
                let Some(point) = other.contour.track_contact_point(&path) else { continue };
                contact.get_or_insert(point);
                // An unassigned import takes its first contacted net. Report the contact
                // with a different net, not an earlier same-net junction or floating stub.
                for &membership in &other.intended_nets {
                    if *connected.get_or_insert(membership) != membership {
                        contact = Some(point);
                        break 'island;
                    }
                }
            }
        }
        if let Some(point) = contact {
            issue.at = point;
        }
    }
    Ok(())
}

/// Pick a real point on a clipped island (preferring an interior point, falling back to an exact
/// boundary vertex) rather than an aggregate bounding-box corner that may sit in intact copper.
fn clip_witness(missing: &Regions) -> Option<Point> {
    if missing.is_empty() {
        return None;
    }
    let to_point = |[x, y]: [f64; 2]| Point { x_nm: x.round() as i64, y_nm: y.round() as i64 };
    for island in missing.islands() {
        let mesh = island.display_mesh(5_000).ok();
        if let Some(mesh) = &mesh {
            for &[a, b, c] in &mesh.triangles {
                let (va, vb, vc) = (mesh.vertices_nm[a as usize], mesh.vertices_nm[b as usize], mesh.vertices_nm[c as usize]);
                let candidate = to_point([(va[0] + vb[0] + vc[0]) / 3., (va[1] + vb[1] + vc[1]) / 3.]);
                if island.contains([candidate.x_nm, candidate.y_nm]).ok().flatten() == Some(true) {
                    return Some(candidate);
                }
            }
        }
        if let Ok(boundaries) = island.boundaries()
            && let Some(edge) = boundaries.first().and_then(|boundary| boundary.outer.first())
        {
            let start = match *edge {
                Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
            };
            return Some(to_point(start));
        }
        if let Some(&vertex) = mesh.as_ref().and_then(|mesh| mesh.vertices_nm.first()) {
            return Some(to_point(vertex));
        }
    }
    missing.bounds_nm().map(|[x, y, _, _]| to_point([x, y]))
}
