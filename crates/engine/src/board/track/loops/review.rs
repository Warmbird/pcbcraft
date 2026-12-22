//! Review is a projection of the same island solver used for routing. Neither a
//! successful connectivity check nor a ranking by length grants permission.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

/// Leave room for the command and live transport envelopes.
pub(super) const REPORT_BYTES: usize = 15 << 20;

pub(super) fn oversized() -> CommandError {
    CommandError::CapExceeded("Loop review exceeds 15 MiB; narrow the net selection.".into())
}

/// One straight-track sub-segment span in board coordinates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TrackSpan {
    pub track: Uuid,
    pub start: Point,
    pub end: Point,
}

/// Merge contiguous sub-edge indices of one straight track into minimal `(start, end)` spans.
fn merge_sub_spans(track: Uuid, sub_pts: &[(Point, Point)], indices: &BTreeSet<usize>) -> Vec<TrackSpan> {
    let mut spans = Vec::new();
    let mut run_start: Option<Point> = None;
    let mut run_end: Option<Point> = None;
    for (sub_idx, &(p_start, p_end)) in sub_pts.iter().enumerate() {
        if indices.contains(&sub_idx) {
            if run_start.is_none() {
                run_start = Some(p_start);
            }
            run_end = Some(p_end);
        } else if let (Some(start), Some(end)) = (run_start.take(), run_end.take())
            && start != end
        {
            spans.push(TrackSpan { track, start, end });
        }
    }
    if let (Some(start), Some(end)) = (run_start, run_end)
        && start != end
    {
        spans.push(TrackSpan { track, start, end });
    }
    spans
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Path {
    tracks: BTreeSet<Uuid>,
    arcs: BTreeSet<Uuid>,
    vias: BTreeSet<Uuid>,
    length_nm: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    track_spans: Vec<TrackSpan>,
}

impl Sweep {
    pub(super) fn permits(&self, id: Uuid) -> bool {
        !self.keep.contains(&id) && self.allowed.as_ref().is_none_or(|allowed| allowed.contains(&id))
    }

    async fn bind(&self, report: &mut LoopRemovalReport, base_tracks: usize) -> Result<BTreeSet<Uuid>, CommandError> {
        apply_review_exclusions_async(report, base_tracks).await;
        let encode_error = |e: serde_json::Error| CommandError::Unavailable(e.to_string());
        let scope = serde_json::to_vec(&(self.board, self.revision, &self.nets, &self.keep)).map_err(encode_error)?;
        let base = Sha256::new_with_prefix(scope);
        let mut ids = BTreeSet::new();
        for (n, row) in report.loops.iter_mut().flatten().enumerate() {
            if n > 0 && n.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if row.exclusion.is_some() {
                continue;
            }
            let bytes = serde_json::to_vec(&(&row, &row.spans, row.width_nm)).map_err(encode_error)?;
            let digest = base.clone().chain_update(bytes).finalize();
            let mut key = [0; 16];
            key.copy_from_slice(&digest[..16]);
            let id = Uuid::from_bytes(key);
            if !ids.insert(id) {
                return Err(invalid());
            }
            row.selection = Some(id);
        }
        Ok(ids)
    }
}

fn invalid() -> CommandError {
    CommandError::InvalidParams("Loop selection is stale, conflicting or unsafe. Preview again with keep_tracks.".into())
}

pub(super) async fn plan(
    source: Arc<Project>,
    candidate: Arc<Project>,
    lands: Arc<Vec<Land>>,
    members: Vec<Vec<usize>>,
    mut sweep: Sweep,
) -> Result<(Arc<Project>, LoopRemovalReport), CommandError> {
    let apply = !sweep.selected.is_empty();
    let replay = apply.then(|| members.clone());
    let base_tracks = candidate.board.tracks.len();
    let (project, mut report) =
        remove_redundant_loops_async(source.clone(), candidate.clone(), lands.clone(), members, BTreeSet::new(), None, true, Some(sweep.clone()))
            .await?;
    let eligible = sweep.bind(&mut report, base_tracks).await?;
    let Some(members) = replay else {
        return Ok((project, report));
    };
    if !sweep.selected.is_subset(&eligible) {
        return Err(invalid());
    }
    let mut allowed = BTreeSet::new();
    let mut untouched = BTreeSet::new();
    for row in report.loops.iter().flatten() {
        let target = if row.selection.is_some_and(|id| sweep.selected.contains(&id)) { &mut allowed } else { &mut untouched };
        target.extend(row.tracks.iter().chain(&row.arcs).chain(&row.vias).copied());
    }
    // Never split an original out from under an unselected candidate.
    if !allowed.is_disjoint(&untouched) {
        return Err(invalid());
    }
    if untouched.is_empty() {
        return Ok((project, report));
    }
    // A subset may change contractions, stub ownership, split capacity or even
    // the surviving route. Re-plan it from the original and compare every row.
    sweep.allowed = Some(allowed);
    let (project, mut checked) =
        remove_redundant_loops_async(source, candidate, lands, members, BTreeSet::new(), None, true, Some(sweep.clone())).await?;
    if sweep.bind(&mut checked, base_tracks).await? != sweep.selected || checked.loops.as_ref().map_or(0, Vec::len) != sweep.selected.len() {
        return Err(invalid());
    }
    Ok((project, checked))
}

/// Rows sharing an original copper item cannot be applied without one another:
/// if any row in a shared-original component is excluded, no subset containing
/// any other row in that component can pass apply-time validation, so exclude
/// the entire component before minting selection IDs.
///
/// Likewise, evaluate straight-track capacity using only eligible components
/// (never crediting deletions from excluded rows). Net-freeing components run
/// first; any positive-delta component that cannot fit within `MAX_TRACKS` is
/// excluded with `"split would exceed track capacity"` and receives no ID.
async fn apply_review_exclusions_async(report: &mut LoopRemovalReport, base_tracks: usize) {
    let Some(rows) = report.loops.as_deref_mut() else {
        return;
    };
    let n = rows.len();
    if n == 0 {
        return;
    }
    let mut uf = UnionFind::new_async(n).await;
    let mut owner: BTreeMap<Uuid, usize> = BTreeMap::new();
    let mut steps = 0usize;
    for (idx, row) in rows.iter().enumerate() {
        for &id in row.tracks.iter().chain(&row.arcs).chain(&row.vias) {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(&first) = owner.get(&id) {
                uf.union(idx, first);
            } else {
                owner.insert(id, idx);
            }
        }
    }
    let mut blocked_roots = BTreeSet::new();
    for (idx, row) in rows.iter().enumerate() {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if row.exclusion.is_some() {
            blocked_roots.insert(uf.find(idx));
        }
    }
    let mut eligible_groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (idx, row) in rows.iter_mut().enumerate() {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        let root = uf.find(idx);
        if blocked_roots.contains(&root) {
            if row.exclusion.is_none() {
                row.exclusion = Some("shares original copper with an excluded loop");
            }
        } else {
            eligible_groups.entry(root).or_default().push(idx);
        }
    }
    if eligible_groups.is_empty() {
        return;
    }

    // Account for actual straight-track slots using only eligible components,
    // without double-counting original tracks shared within a component.
    let mut projected = base_tracks;
    let mut growing: Vec<(Vec<usize>, usize, usize)> = Vec::new();
    for members in eligible_groups.into_values() {
        let mut seen_tracks = BTreeSet::new();
        let mut freed = 0usize;
        let mut added_tails = 0usize;
        for &idx in &members {
            let Some(row) = rows.get(idx) else { continue };
            for &id in &row.tracks {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if !seen_tracks.insert(id) {
                    continue;
                }
                if let Ok(si) = report.split_tracks.binary_search_by_key(&id, |split| split.original) {
                    let tails = report.split_tracks.get(si).map_or(0, |split| split.kept_tracks.len());
                    added_tails = added_tails.saturating_add(tails.saturating_sub(1));
                } else if report.removed_tracks.binary_search(&id).is_ok() {
                    freed = freed.saturating_add(1);
                }
            }
        }
        if added_tails <= freed {
            projected = projected.saturating_sub(freed).saturating_add(added_tails);
        } else {
            growing.push((members, freed, added_tails));
        }
    }

    for (members, freed, added_tails) in growing {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        let next = projected.saturating_sub(freed).saturating_add(added_tails);
        if next <= MAX_TRACKS {
            projected = next;
        } else {
            for idx in members {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let Some(row) = rows.get_mut(idx) {
                    row.exclusion = Some("split would exceed track capacity");
                }
            }
        }
    }
}

type Removed = BTreeMap<usize, BTreeMap<usize, Option<usize>>>;

impl IslandContext<'_> {
    fn strand(&self, local: usize) -> Option<&Strand<'_>> {
        self.island_tracks.get(local).and_then(|&index| self.tracks.get(index))
    }

    pub(super) async fn permitted(&self, review: &Sweep, chain: &CompEdge) -> bool {
        for (n, &local) in chain.track_sub_edges.keys().enumerate() {
            if n > 0 && n.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if self.strand(local).is_none_or(|track| !review.permits(track.id())) {
                return false;
            }
        }
        true
    }

    pub(super) async fn explain_block(&self, block: &[usize], edges: &[Edge], outcome: &mut IslandOutcome) {
        for (n, &index) in block.iter().enumerate() {
            if n > 0 && n.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(track) = edges.get(index).and_then(|e| self.strand(e.track_local)) {
                outcome.exclusions.insert(track.id(), "ring or protected cycle without a removable path");
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn describe_paths(
        &self,
        review: &Sweep,
        verts: &[Vertex],
        edges: &[Edge],
        adj: &[Vec<(usize, usize)>],
        track_sub_edges: &[Vec<(Point, Point)>],
        removed: &Removed,
        outcome: &mut IslandOutcome,
        retained_bytes: &mut usize,
    ) -> Result<(), CommandError> {
        for &id in &outcome.kept_locked {
            let reason = if self.pour_items.contains(&id) {
                "pour connection"
            } else if self.pad_tracks.contains(&id) {
                "interior pad connection"
            } else if self.local_nets.copper(id).is_some() {
                "local net assignment"
            } else if let Ok(i) = self.vias.binary_search_by_key(&id, |via| via.id) {
                let via = &self.vias[i];
                if !via.test_points.is_empty() {
                    "test point"
                } else if via.net_assignment.is_some() {
                    "assigned via"
                } else {
                    "locked via"
                }
            } else {
                "locked track"
            };
            outcome.exclusions.insert(id, reason);
        }
        let mut straight_local: BTreeMap<Uuid, usize> = BTreeMap::new();
        for (local_ti, &ti) in self.island_tracks.iter().enumerate() {
            if local_ti > 0 && local_ti.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(Strand::Straight(line)) = self.tracks.get(ti) {
                straight_local.insert(line.id, local_ti);
            }
        }
        coalesce_dependent_loops_async(&mut outcome.loops).await;
        for row in &mut outcome.loops {
            yield_unit().await;
            let mut row_subs: BTreeMap<Uuid, BTreeSet<usize>> = BTreeMap::new();
            for (step, &(track_id, sub_idx)) in row.spans.iter().enumerate() {
                if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                row_subs.entry(track_id).or_default().insert(sub_idx);
            }
            for (&track_id, removed_indices) in &row_subs {
                let Some(&local_ti) = straight_local.get(&track_id) else { continue };
                let Some(sub_pts) = track_sub_edges.get(local_ti) else { continue };
                row.track_spans.extend(merge_sub_spans(track_id, sub_pts, removed_indices));
                if removed_indices.len() < sub_pts.len() {
                    let surviving_indices: BTreeSet<usize> =
                        (0..sub_pts.len()).filter(|sub_idx| !removed.get(&local_ti).is_some_and(|subs| subs.contains_key(sub_idx))).collect();
                    row.tail_spans.extend(merge_sub_spans(track_id, sub_pts, &surviving_indices));
                }
            }
            let mut seen_stub = BTreeSet::new();
            for &track_id in &row.tracks {
                if row_subs.contains_key(&track_id) || !seen_stub.insert(track_id) {
                    continue;
                }
                let Some(&local_ti) = straight_local.get(&track_id) else { continue };
                let Some(&ti) = self.island_tracks.get(local_ti) else { continue };
                if let Some(Strand::Straight(line)) = self.tracks.get(ti)
                    && line.start != line.end
                {
                    row.track_spans.push(TrackSpan { track: track_id, start: line.start, end: line.end });
                }
            }
            let span_bytes = row.track_spans.len().saturating_add(row.tail_spans.len()).saturating_mul(128);
            *retained_bytes = retained_bytes.checked_sub(span_bytes).ok_or_else(oversized)?;
            let graph = Surviving { context: self, verts, edges, adj, track_sub_edges, removed };
            let resolved = if review.keep.is_empty() { None } else { graph.paths(&row.end_pairs, Some(&review.keep)).await };
            let path = match resolved {
                Some(path) => Some(path),
                None => {
                    row.exclusion = Some("ambiguous: identify the complete retained path with keep_tracks");
                    graph.paths(&row.end_pairs, None).await
                }
            };
            if let Some((path, width)) = path {
                if row.width_nm > width {
                    row.exclusion = Some("wider than retained path");
                }
                // A single surviving route can occur in thousands of rows. Charge every
                // occurrence across islands before retaining it (quoted UUID = 38 bytes;
                // each serialized span = ~128 bytes).
                let count = path.tracks.len() + path.arcs.len() + path.vias.len();
                let charge = count.saturating_mul(38).saturating_add(path.track_spans.len().saturating_mul(128));
                *retained_bytes = retained_bytes.checked_sub(charge).ok_or_else(oversized)?;
                row.retained = path;
            } else {
                row.exclusion = Some("no independent surviving path");
            }
        }
        Ok(())
    }
}

/// Fold peeled chains whose removed unpinned endpoints were absorbed by a later
/// contracted peel into one atomic reviewable candidate bound to surviving ends.
async fn coalesce_dependent_loops_async(loops: &mut Vec<RemovedLoop>) {
    let n = loops.len();
    if n <= 1 {
        return;
    }
    let mut absorbed_by: BTreeMap<usize, usize> = BTreeMap::new();
    let mut steps = 0usize;
    for (idx, row) in loops.iter().enumerate() {
        for &vert in &row.absorbed_verts {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            absorbed_by.insert(vert, idx);
        }
    }
    if absorbed_by.is_empty() {
        return;
    }
    let mut uf = UnionFind::new_async(n).await;
    let mut any_merged = false;
    for (idx, row) in loops.iter().enumerate() {
        for &(u, v) in &row.end_pairs {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Some(&owner) = absorbed_by.get(&u)
                && uf.find(idx) != uf.find(owner)
            {
                uf.union(idx, owner);
                any_merged = true;
            }
            if let Some(&owner) = absorbed_by.get(&v)
                && uf.find(idx) != uf.find(owner)
            {
                uf.union(idx, owner);
                any_merged = true;
            }
        }
    }
    if !any_merged {
        return;
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for idx in 0..n {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        groups.entry(uf.find(idx)).or_default().push(idx);
    }
    let mut old: Vec<Option<RemovedLoop>> = loops.drain(..).map(Some).collect();
    for members in groups.into_values() {
        let mut iter = members.into_iter();
        let Some(first_idx) = iter.next() else { continue };
        let Some(mut acc) = old.get_mut(first_idx).and_then(Option::take) else { continue };
        if iter.len() == 0 {
            loops.push(acc);
            continue;
        }
        let mut group_absorbed: BTreeSet<usize> = acc.absorbed_verts.iter().copied().collect();
        let mut raw_ends = std::mem::take(&mut acc.end_pairs);
        for idx in iter {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let Some(other) = old.get_mut(idx).and_then(Option::take) else { continue };
            acc.width_nm = acc.width_nm.max(other.width_nm);
            acc.length_nm = acc.length_nm.saturating_add(other.length_nm);
            extend_vec_async(&mut acc.tracks, other.tracks).await;
            extend_vec_async(&mut acc.arcs, other.arcs).await;
            extend_vec_async(&mut acc.vias, other.vias).await;
            extend_vec_async(&mut acc.spans, other.spans).await;
            group_absorbed.extend(other.absorbed_verts.iter().copied());
            extend_vec_async(&mut acc.absorbed_verts, other.absorbed_verts).await;
            raw_ends.extend(other.end_pairs);
        }
        let mut surviving_verts = BTreeSet::new();
        for (u, v) in raw_ends {
            if !group_absorbed.contains(&u) {
                surviving_verts.insert(u);
            }
            if !group_absorbed.contains(&v) {
                surviving_verts.insert(v);
            }
        }
        let mut verts_iter = surviving_verts.into_iter();
        if let Some(anchor) = verts_iter.next() {
            acc.end_pairs = verts_iter.map(|v| (anchor, v)).collect();
        }
        loops.push(acc);
    }
}

/// Trace actual surviving sub-edges, not the entire island or an intermediate
/// route that another proposed removal will peel away.
struct Surviving<'a, 'b> {
    context: &'a IslandContext<'b>,
    verts: &'a [Vertex],
    edges: &'a [Edge],
    adj: &'a [Vec<(usize, usize)>],
    track_sub_edges: &'a [Vec<(Point, Point)>],
    removed: &'a Removed,
}
impl Surviving<'_, '_> {
    async fn paths(&self, end_pairs: &[(usize, usize)], keep: Option<&BTreeSet<Uuid>>) -> Option<(Path, i64)> {
        if end_pairs.is_empty() {
            return None;
        }
        let mut combined = Path::default();
        let mut width = i64::MAX;
        let mut seen_edges = BTreeSet::new();
        let mut kept_subs: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        for &pair in end_pairs {
            let pair_width = self.trace_into(pair, keep, &mut combined, &mut seen_edges, &mut kept_subs).await?;
            width = width.min(pair_width);
        }
        for (step, (local_ti, sub_indices)) in kept_subs.into_iter().enumerate() {
            if step > 0 && step.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let Some(track) = self.context.strand(local_ti) else { continue };
            let Some(sub_pts) = self.track_sub_edges.get(local_ti) else { continue };
            combined.track_spans.extend(merge_sub_spans(track.id(), sub_pts, &sub_indices));
        }
        combined.track_spans.sort_by_key(|span| (span.track, span.start.x_nm, span.start.y_nm, span.end.x_nm, span.end.y_nm));
        Some((combined, width))
    }

    async fn trace_into(
        &self,
        (start, end): (usize, usize),
        keep: Option<&BTreeSet<Uuid>>,
        path: &mut Path,
        seen_edges: &mut BTreeSet<usize>,
        kept_subs: &mut BTreeMap<usize, BTreeSet<usize>>,
    ) -> Option<i64> {
        if start == end {
            return None;
        }
        let mut queue = VecDeque::from([start]);
        let mut parent = BTreeMap::new();
        let mut steps = 0usize;
        while let Some(v) = queue.pop_front() {
            if v == end {
                break;
            }
            for &(i, next) in self.adj.get(v)? {
                steps += 1;
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let edge = self.edges.get(i)?;
                if next == start
                    || parent.contains_key(&next)
                    || self.removed.get(&edge.track_local).is_some_and(|subs| subs.contains_key(&edge.sub_index))
                {
                    continue;
                }
                let track = self.context.strand(edge.track_local)?;
                if keep.is_some_and(|ids| !ids.contains(&track.id())) {
                    continue;
                }
                parent.insert(next, (v, i));
                queue.push_back(next);
            }
        }
        let mut width = i64::MAX;
        let mut v = end;
        loop {
            steps += 1;
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            for &local in &self.verts.get(v)?.old_vias {
                path.vias.insert(self.context.vias.get(*self.context.island_vias.get(local)?)?.id);
            }
            if v == start {
                break;
            }
            let &(prev, i) = parent.get(&v)?;
            let edge = self.edges.get(i)?;
            let track = self.context.strand(edge.track_local)?;
            width = width.min(track.width_nm());
            if seen_edges.insert(i) {
                match track {
                    Strand::Straight(_) => {
                        path.tracks.insert(track.id());
                        kept_subs.entry(edge.track_local).or_default().insert(edge.sub_index);
                    }
                    Strand::Circular(..) => {
                        path.arcs.insert(track.id());
                    }
                };
                path.length_nm = path.length_nm.saturating_add(edge.span_nm);
            }
            v = prev;
        }
        Some(width)
    }
}
