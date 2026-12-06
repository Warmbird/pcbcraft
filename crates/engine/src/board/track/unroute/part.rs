//! Remove part-side arms while reserving routed paths between retained contacts.
use super::*;
use std::collections::BTreeMap;

/// Unroute copper leading from the pads of one placed footprint on an explicit board.
pub const UNROUTE_PART: &str = "pcb.unroute_part";

#[derive(Default, serde::Serialize)]
struct NetRemoval {
    net: usize,
    name: Option<String>,
    tracks: Vec<Uuid>,
    vias: Vec<Uuid>,
}

impl Session {
    /// Plan all affected pads against one revision; preview validates the same candidate
    /// and a nonempty apply publishes a single authored change for every affected net.
    pub(crate) fn unroute_part(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(UNROUTE_PART, params)?;
        while !job.step(1024) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Part unroute preparation returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?
            .1
            .ok_or_else(|| CommandError::Unavailable("Part unroute preparation returned no report.".into()))
    }
}

/// Validate the same prospective deletion for preview and apply. Only apply returns a candidate.
/// Planning yields per footprint, pad, membership, contact, and traversal step, as pad-to-pad unroute does.
pub(super) async fn prepare(project: &Project, target: BoardTarget, params: &Value) -> Prepared {
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let footprint = params["footprint"].as_str().unwrap_or_default();
    if !view.placement(footprint).is_some_and(|placement| placement.reference_on(project).is_some()) {
        return Err(CommandError::NotFound("Unknown placed footprint on the addressed board.".into()));
    }
    let report = plan(view, footprint).await?;
    let dry_run = params["dry_run"].as_bool() == Some(true);
    let mut candidate = None;
    if !report.is_empty() {
        let mut tracks = Vec::new();
        let mut vias = Vec::new();
        for group in &report {
            yield_unit().await;
            for &id in &group.tracks {
                yield_unit().await;
                tracks.push(id);
            }
            for &id in &group.vias {
                yield_unit().await;
                vias.push(id);
            }
        }
        candidate = delete_candidate(project, &tracks, &vias).await?;
    }
    if let Some(candidate) = &candidate
        && super::has_placed_net_ties(candidate)
    {
        let view = candidate.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let geometry = crate::board::clearance::BoardGeometry::try_with_arcs(view).map_err(CommandError::InvalidParams)?;
        super::validate_tie_contacts(project, target, &geometry, &BTreeSet::new(), &BTreeSet::new())?;
    }
    Ok((candidate.filter(|_| !dry_run), json!({"dry_run":dry_run,"footprint":footprint,"removed_by_net":report})))
}

/// Resolve by intrinsic membership, never by the display name, and only walk islands
/// reached from the part's assigned pads. An overlapping land or conflicting intent
/// makes an island ambiguous; leave that island alone without blocking other nets.
async fn plan(view: BoardView<'_>, footprint: &str) -> Result<Vec<NetRemoval>, CommandError> {
    let lands = project_lands(view).await?;
    let (tracks, vias) = (view.tracks(), view.vias());
    if tracks.is_empty() && vias.is_empty() {
        return Ok(Vec::new());
    }
    let project = view.project();
    let local = &project.board.local_nets;
    let accepted = if let Some(baseline) = &project.board.baseline {
        let mut index = BTreeMap::new();
        for (net_index, net) in baseline.nets.iter().enumerate() {
            plan_unit().await;
            for terminal in &net.terminals {
                plan_unit().await;
                index.insert((terminal.component, terminal.terminal.as_str()), net_index);
            }
        }
        Some(index)
    } else {
        None
    };
    let mut has_assigned_via = false;
    for via in vias {
        plan_unit().await;
        if via.net_assignment.is_some() {
            has_assigned_via = true;
            break;
        }
    }
    let intent = if has_assigned_via { project.board_intent_memberships_cooperative(accepted.as_ref()).await } else { Default::default() };
    let graph = accepted.is_none().then(|| project.borrowed_electrical_connectivity());
    let mut membership = Vec::with_capacity(lands.len() + tracks.len() + vias.len());
    for land in &lands {
        plan_unit().await;
        let net = super::super::super::Pad::parse(&land.key.0, &land.key.1)
            .and_then(|pad| {
                local.pad(pad).map(|(member, _)| member).or_else(|| {
                    project.board.component_pin_for(pad).and_then(|(component, terminal)| {
                        if let Some(accepted) = &accepted {
                            accepted.get(&(component, terminal)).copied()
                        } else {
                            graph?.net_index_for(project.component_terminal(component, terminal)?)
                        }
                    })
                })
            })
            .or(land.role_membership);
        membership.push(net);
    }
    if local.is_empty() {
        membership.resize(lands.len() + tracks.len(), None);
    } else {
        for track in tracks {
            plan_unit().await;
            membership.push(local.copper(track.id));
        }
    }
    for via in vias {
        plan_unit().await;
        let net = if let Some(address) = via.net_assignment {
            (project.via_net_state(address) == "active").then(|| intent.ids.get(&address.net).copied()).flatten()
        } else {
            local.copper(via.id)
        };
        membership.push(net);
    }
    let pads = lands.len();
    let via_start = pads + tracks.len();
    let nodes = membership.len();
    // Node IDs come from the same projection, but out-of-range lookups skip rather than panic.
    let member = |node: usize| membership.get(node).copied().flatten();
    let selected = |node: usize| lands.get(node).is_some_and(|land| land.key.0 == footprint && member(node).is_some());
    let mut any_selected = false;
    for node in 0..pads {
        plan_unit().await;
        if selected(node) {
            any_selected = true;
            break;
        }
    }
    if !any_selected {
        return Ok(Vec::new());
    }
    let contacts = Contacts::new(&lands, tracks, vias).await;
    let track = |node: usize| node.checked_sub(pads).and_then(|index| tracks.get(index));
    let via = |node: usize| node.checked_sub(via_start).and_then(|index| vias.get(index));
    let anchor = |node| {
        if node < pads {
            !selected(node)
        } else if node < via_start {
            track(node).is_some_and(|track| track.locked)
        } else {
            via(node).is_some_and(|via| via.locked || via.net_assignment.is_some())
        }
    };

    let mut seen = vec![false; nodes];
    let mut parent = vec![None; nodes];
    let no_removals = vec![false; nodes];
    let mut protected = vec![false; nodes];
    let mut report = BTreeMap::new();
    for root in 0..pads {
        yield_unit().await;
        if !selected(root) || seen.get_mut(root).map(|seen| std::mem::replace(seen, true)) != Some(false) {
            continue;
        }
        let mut island = contacts.walk_from(vec![root], |_, node| seen.get_mut(node).is_some_and(|seen| !std::mem::replace(seen, true))).await;
        // `selected` admits only pads with membership; skip defensively rather than panic.
        let Some(net) = member(root) else {
            continue;
        };
        let mut ambiguous = false;
        for &node in &island {
            yield_unit().await;
            if member(node).is_some_and(|member| member != net)
                || (via(node).is_some_and(|via| via.net_assignment.is_some()) && member(node).is_none())
            {
                ambiguous = true;
                break;
            }
        }
        if ambiguous || overlaps_pad(&contacts, &island, pads).await {
            continue;
        }
        island.sort_unstable();
        if !reserve_paths(&contacts, &island, anchor, &no_removals, &mut parent, &mut protected).await {
            continue;
        }
        let mut cut = exclusive_arms(&contacts, &lands, tracks, vias, &island, &protected, selected).await;
        let mut survivors = Vec::new();
        for &node in &island {
            yield_unit().await;
            if !cut.contains(&node) && (protected.get(node) == Some(&true) || !selected(node)) {
                survivors.push(node);
            }
        }
        // Automatic vias on an arm can still be attached to copper that stays, even
        // indirectly through another via. Only delete vias that lose those contacts.
        contacts.walk_from(survivors, |_, via| via >= via_start && cut.remove(&via)).await;
        for removed in cut {
            yield_unit().await;
            let group = report.entry(net).or_insert_with(|| NetRemoval {
                net,
                name: local.name(net).map(str::to_owned).or_else(|| intent.names.get(&net).cloned()).or_else(|| {
                    if let Some(baseline) = &project.board.baseline {
                        baseline.net_name(net)
                    } else {
                        Some(project.borrowed_electrical_connectivity().net_name(net))
                    }
                }),
                ..NetRemoval::default()
            });
            if let Some(track) = track(removed) {
                group.tracks.push(track.id);
            } else if let Some(via) = via(removed) {
                group.vias.push(via.id);
            }
        }
    }
    let mut groups = Vec::with_capacity(report.len());
    for mut group in report.into_values() {
        yield_unit().await;
        group.tracks.sort_unstable();
        group.vias.sort_unstable();
        groups.push(group);
    }
    Ok(groups)
}

/// Strict pad overlap on a shared layer makes membership ambiguous, so the island is left alone.
async fn overlaps_pad(contacts: &Contacts, island: &[usize], pads: usize) -> bool {
    for &node in island {
        yield_unit().await;
        if node < pads && !contacts.contacts(node, true).await.is_empty() {
            return true;
        }
    }
    false
}

/// Keep the union of stable shortest paths from the first retained contact to all
/// others, as the pad-to-pad operation does. Returns false if a retained contact has
/// no path to the root, so the caller leaves that island untouched. Scratch arrays
/// are shared by board-wide node ID, but each call visits a disjoint island.
async fn reserve_paths(
    contacts: &Contacts,
    island: &[usize],
    anchor: impl Fn(usize) -> bool,
    no_removals: &[bool],
    parent: &mut [Option<usize>],
    protected: &mut [bool],
) -> bool {
    let mut anchors = Vec::new();
    for &node in island {
        yield_unit().await;
        if anchor(node) {
            anchors.push(node);
        }
    }
    let Some(&root) = anchors.first() else { return true };
    let Some(mark) = protected.get_mut(root) else { return false };
    *mark = true;
    if anchors.len() < 2 {
        return true;
    }
    contacts.walk(root, no_removals, parent).await;
    for mut node in anchors.into_iter().skip(1) {
        loop {
            match protected.get(node) {
                Some(true) => break,
                Some(false) => {}
                None => return false,
            }
            yield_unit().await;
            let Some(&Some(predecessor)) = parent.get(node) else { return false };
            if let Some(mark) = protected.get_mut(node) {
                *mark = true;
            }
            node = predecessor;
        }
    }
    true
}

/// Remove only selected-pad branches with at most one attachment to the reserved network.
/// Preserve a component that may bypass retained copper, including any spur. Count
/// physical junctions, not graph vertices: multiple copper items can meet at one site.
async fn exclusive_arms(
    contacts: &Contacts,
    lands: &[Land],
    tracks: &[Track],
    vias: &[Via],
    island: &[usize],
    protected: &[bool],
    selected: impl Fn(usize) -> bool,
) -> BTreeSet<usize> {
    let pads = lands.len();
    let track = |node: usize| node.checked_sub(pads).and_then(|index| tracks.get(index));
    let mut candidates = BTreeSet::new();
    for &node in island {
        yield_unit().await;
        if protected.get(node) == Some(&false) {
            candidates.insert(node);
        }
    }
    let mut cut = BTreeSet::new();
    while let Some(root) = candidates.pop_first() {
        yield_unit().await;
        let mut boundary = BTreeMap::<_, Vec<_>>::new();
        let branch = contacts
            .walk_from(vec![root], |node, neighbor| {
                if protected.get(neighbor) == Some(&true) {
                    boundary.entry(neighbor).or_default().push(node);
                }
                candidates.remove(&neighbor)
            })
            .await;
        let needs_junction = boundary.len() > 1 || boundary.first_key_value().is_some_and(|(&node, _)| track(node).is_some());
        if needs_junction && !one_junction(contacts, lands, tracks, vias, &boundary).await {
            continue;
        }
        let mut touches_selected = false;
        for &node in &branch {
            yield_unit().await;
            if selected(node) {
                touches_selected = true;
                break;
            }
        }
        if !touches_selected {
            for &node in boundary.keys() {
                yield_unit().await;
                if selected(node) {
                    touches_selected = true;
                    break;
                }
            }
        }
        if touches_selected {
            for node in branch {
                yield_unit().await;
                if node >= pads {
                    cut.insert(node);
                }
            }
        }
    }
    cut
}

/// Certify every boundary edge at one centerline/center site. Adjacency alone is
/// insufficient: adjacent retained items can still be contacted at different sites.
async fn one_junction(contacts: &Contacts, lands: &[Land], tracks: &[Track], vias: &[Via], boundary: &BTreeMap<usize, Vec<usize>>) -> bool {
    let track = |node: usize| node.checked_sub(lands.len()).and_then(|index| tracks.get(index));
    let via = |node: usize| node.checked_sub(lands.len() + tracks.len()).and_then(|index| vias.get(index));
    let mut site = None;
    let mut layers: Option<Vec<Uuid>> = None;
    let mut retained_layers = BTreeSet::new();
    let mut retained_plated_layers = BTreeSet::new();
    let mut retained_via = false;
    for (&node, hits) in boundary {
        yield_unit().await;
        let trunk = track(node);
        let pad = lands.get(node);
        let junction = via(node);
        let center = pad.map(|land| land.center).or_else(|| junction.map(|via| via.at));
        retained_via |= junction.is_some();
        let here = if pad.is_some() {
            let mut pad_layers = Vec::new();
            for other in contacts.pad_nodes(node) {
                yield_unit().await;
                if let Some(land) = lands.get(other) {
                    for &layer in &land.layers {
                        if !pad_layers.contains(&layer) {
                            pad_layers.push(layer);
                        }
                    }
                }
            }
            pad_layers.sort_unstable();
            Some(pad_layers)
        } else {
            trunk.map(|track| vec![track.layer])
        };
        if let Some(here) = here {
            if let Some(common) = &mut layers {
                common.retain(|layer| here.contains(layer));
            } else {
                layers = Some(here.clone());
            }
            // A projected pad with multiple resolved layers (including split-layer lands and
            // omitted-land barrels of the same physical pad) transports copper between them.
            if pad.is_some() && here.len() > 1 {
                retained_plated_layers.insert(here.clone());
            }
            retained_layers.insert(here);
        }
        for &hit in hits {
            yield_unit().await;
            let at = if let Some(arm) = track(hit) {
                trunk.and_then(|trunk| junction_site(trunk, arm)).or_else(|| center.filter(|p| *p == arm.start || *p == arm.end))
            } else if let Some(arm) = via(hit) {
                (center == Some(arm.at) || trunk.is_some_and(|t| on_centerline(t, arm.at))).then_some(arm.at)
            } else {
                None
            };
            let Some(at) = at else { return false };
            if site.is_some_and(|site| site != at) {
                return false;
            }
            site = Some(at);
        }
    }
    if site.is_none() {
        return false;
    }
    if retained_via || layers.is_some_and(|common| !common.is_empty()) {
        return true;
    }
    // Coincident items on separate layers need retained copper at the exact site.
    // A retained plated pad bridges only items on its resolved layers.
    'bridges: for bridge in retained_plated_layers {
        for item in &retained_layers {
            yield_unit().await;
            if !item.iter().any(|layer| bridge.contains(layer)) {
                continue 'bridges;
            }
        }
        return true;
    }
    false
}

fn cross(a: Point, b: Point, c: Point, d: Point) -> i128 {
    i128::from(b.x_nm - a.x_nm) * i128::from(d.y_nm - c.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(d.x_nm - c.x_nm)
}

fn on_centerline(track: &Track, p: Point) -> bool {
    cross(track.start, track.end, track.start, p) == 0
        && (track.start.x_nm.min(track.end.x_nm)..=track.start.x_nm.max(track.end.x_nm)).contains(&p.x_nm)
        && (track.start.y_nm.min(track.end.y_nm)..=track.start.y_nm.max(track.end.y_nm)).contains(&p.y_nm)
}

/// Certify a single transverse endpoint junction on the retained centerline. Parallel
/// overlaps, contour-only contacts, and crossings without an endpoint are ambiguous.
fn branch_site(trunk: &Track, arm: &Track) -> Option<Point> {
    if cross(trunk.start, trunk.end, arm.start, arm.end) == 0 {
        return None;
    }
    [arm.start, arm.end].into_iter().find(|&p| on_centerline(trunk, p))
}

/// Also admit a straight daisy-chain end, but never count a collinear overlap as one site.
fn junction_site(trunk: &Track, arm: &Track) -> Option<Point> {
    branch_site(trunk, arm).or_else(|| {
        [(arm.start, arm.end), (arm.end, arm.start)].into_iter().find_map(|(site, arm_end)| {
            let trunk_end = if site == trunk.start {
                trunk.end
            } else if site == trunk.end {
                trunk.start
            } else {
                return None;
            };
            (!on_centerline(trunk, arm_end) && !on_centerline(arm, trunk_end)).then_some(site)
        })
    })
}

#[cfg(test)]
mod tests;
