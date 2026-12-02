//! Remove definite physical leaves without modifying surviving copper.
use super::{CLIP_DANGLING_TRACKS, CLIP_REPORT_MAX_BYTES, Copper, IslandBuilder, Land, Track, Via, lands, merge::report_fits, protect_locked};
use crate::{
    CommandError, Project, Session,
    board::{
        clearance::{ClearanceQuery, ObjectKind},
        geometry::Contour,
        view::BoardTarget,
        work::yield_unit,
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};
use uuid::Uuid;

pub(crate) const SELECTION_LIMIT: usize = 2048;
const CONTACT_LIMIT: usize = 32768;

/// Accept only distinct, non-nil IDs in the lowercase hyphenated spelling advertised by the command schema.
pub(crate) fn valid_track_ids(value: &Value) -> bool {
    let Some(ids) = value.as_array() else { return false };
    if ids.is_empty() || ids.len() > SELECTION_LIMIT {
        return false;
    }
    let mut seen = BTreeSet::new();
    ids.iter().all(|id| {
        let Some(text) = id.as_str() else { return false };
        Uuid::parse_str(text).is_ok_and(|id| !id.is_nil() && id.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == text && seen.insert(id))
    })
}

/// A definite leaf has one free end and no mid-stroke attachment. Pads and vias protect
/// the track that contacts them, even if its other end does not touch another track.
#[derive(Default)]
struct Leaf {
    start: usize,
    end: usize,
    middle: usize,
    protected: bool,
}

impl Leaf {
    /// Whether the track can be clipped now: unprotected, with no mid-stroke contact, and
    /// with at least one end touching nothing.
    fn free(&self) -> bool {
        !self.protected && self.middle == 0 && (self.start == 0 || self.end == 0)
    }

    /// Count one touching unlocked track. Bit 0 of `mask` means it touches this track's
    /// start, bit 1 its end; `0` means it touches only the middle of the stroke.
    fn add(&mut self, mask: u8) {
        self.start += usize::from(mask & 1 != 0);
        self.end += usize::from(mask & 2 != 0);
        self.middle += usize::from(mask == 0);
    }

    /// Undo one [`Leaf::add`] after that neighbour was clipped. The same `mask` is passed
    /// exactly once per counted contact, so the counts never underflow.
    fn remove(&mut self, mask: u8) {
        self.start -= usize::from(mask & 1 != 0);
        self.end -= usize::from(mask & 2 != 0);
        self.middle -= usize::from(mask == 0);
    }
}

/// The selected tracks to remove, found by repeatedly peeling definite leaves.
///
/// Each selected track counts its same-layer, non-mechanical copper contacts. A locked track,
/// or any contact with a pad, via or locked track, protects it for good. Contacts with
/// unlocked tracks are counted at its start, its end or mid-stroke. A free track (see
/// [`Leaf::free`]) is removed, and each selected neighbour forgets that contact; neighbours
/// that become free are removed in turn, in UUID order. Unselected tracks are never removed
/// and keep their contacts counted. Refuses with `CapExceeded` after 32768 candidate
/// contacts, and with `Unavailable` if a selected track has no prepared contour.
async fn clipping_plan(query: &ClearanceQuery, tracks: &[Track], selection: &BTreeSet<Uuid>) -> Result<BTreeSet<Uuid>, CommandError> {
    let objects = query.objects();
    let mut sources = BTreeMap::new();
    for (index, obj) in objects.iter().enumerate() {
        if index & 63 == 0 {
            yield_unit().await;
        }
        if obj.kind == ObjectKind::Track
            && let Ok(id) = Uuid::parse_str(&obj.name)
            && selection.contains(&id)
        {
            sources.insert(id, index);
        }
    }
    let mut remaining = BTreeMap::new();
    let mut dependents: BTreeMap<usize, Vec<(Uuid, u8)>> = BTreeMap::new();
    let mut contact_budget = CONTACT_LIMIT;
    for &id in selection {
        yield_unit().await;
        let Ok(pos) = tracks.binary_search_by_key(&id, |track| track.id) else {
            return Err(CommandError::InvalidParams("tracks must be unique IDs of existing board items".into()));
        };
        let t = &tracks[pos];
        let mut leaf = Leaf { protected: t.locked, ..Leaf::default() };
        if !leaf.protected {
            let source = sources.get(&id).copied().ok_or_else(|| CommandError::Unavailable("Selected track has no prepared contour.".into()))?;
            let radius = t.width_nm as f64 / 2.;
            let at_start = Contour::capsule(t.start, t.start, radius);
            let at_end = Contour::capsule(t.end, t.end, radius);
            let own = &objects[source].contour;
            let candidates = query
                .candidates_with_budget(own, t.layer, &mut contact_budget)?
                .ok_or_else(|| CommandError::CapExceeded(format!("Clip search exceeds {CONTACT_LIMIT} candidate contacts; select fewer tracks.")))?;
            for other in candidates {
                let part = &objects[other];
                if other == source || part.mechanical || !own.touches(&part.contour) {
                    continue;
                }
                let other_id = (part.kind == ObjectKind::Track).then(|| Uuid::parse_str(&part.name).ok()).flatten();
                let other_unlocked =
                    other_id.is_some_and(|track| tracks.binary_search_by_key(&track, |item| item.id).ok().is_some_and(|pos| !tracks[pos].locked));
                if !other_unlocked {
                    leaf.protected = true;
                    break;
                }
                let mask = u8::from(at_start.touches(&part.contour)) | (u8::from(at_end.touches(&part.contour)) << 1);
                leaf.add(mask);
                if other_id.is_some_and(|track| selection.contains(&track)) {
                    dependents.entry(other).or_default().push((id, mask));
                }
            }
        }
        remaining.insert(id, leaf);
    }
    let mut ready: BTreeSet<_> = remaining.iter().filter_map(|(&id, leaf)| leaf.free().then_some(id)).collect();
    let mut removed = BTreeSet::new();
    let mut peeled = 0usize;
    while let Some(id) = ready.pop_first() {
        if peeled & 63 == 0 {
            yield_unit().await;
        }
        peeled += 1;
        remaining.remove(&id);
        removed.insert(id);
        if let Some(users) = sources.get(&id).and_then(|source| dependents.get(source)) {
            for &(neighbor, mask) in users {
                if let Some(leaf) = remaining.get_mut(&neighbor) {
                    leaf.remove(mask);
                    if leaf.free() {
                        ready.insert(neighbor);
                    }
                }
            }
        }
    }
    Ok(removed)
}

/// Build copper islands in bounded resumable steps so large boards stay cancellable.
async fn build_islands_resumable(lands: &[Land], tracks: &[Track], vias: &[Via]) -> Copper {
    let mut builder = IslandBuilder::new(lands, tracks, vias);
    while !builder.step(256) {
        yield_unit().await;
    }
    builder.finish(lands, tracks, vias).0
}

/// Island numbers can change after deletion. Require an exact bijection for every surviving
/// item rather than comparing unstable numbers or merely checking that no short was created.
pub(super) fn same_partition(before: &Copper, after: &Copper, removed: &BTreeSet<Uuid>) -> bool {
    if before.pads.len() != after.pads.len() || before.vias.len() != after.vias.len() || before.tracks.len() != after.tracks.len() + removed.len() {
        return false;
    }
    let mut forward = BTreeMap::new();
    let mut reverse = BTreeMap::new();
    let mut matches = |old, new| {
        forward.get(&old).is_none_or(|n| *n == new) && reverse.get(&new).is_none_or(|o| *o == old) && {
            forward.insert(old, new);
            reverse.insert(new, old);
            true
        }
    };
    after.pads.iter().all(|(id, &island)| before.pads.get(id).is_some_and(|&old| matches(old, island)))
        && after.vias.iter().all(|(id, &island)| before.vias.get(id).is_some_and(|&old| matches(old, island)))
        && after.tracks.iter().all(|(id, &island)| !removed.contains(id) && before.tracks.get(id).is_some_and(|&old| matches(old, island)))
}

/// Result of a completed dangling-track clip preparation, ready for shared validation and commit.
pub(super) struct PreparedClip {
    pub(super) candidate: Option<Project>,
    pub(super) report: Value,
}

/// Resumable planner for `pcb.clip_dangling_tracks`. Dropping the planner cancels remaining work
/// cleanly without changing the board, revision or undo history.
pub(super) struct Planner {
    work: Pin<Box<dyn Future<Output = Result<PreparedClip, CommandError>> + Send>>,
    completed: usize,
}

impl Planner {
    /// Capture immutable inputs and a prepared clearance query; planning advances per `step`.
    pub(super) fn new(
        snapshot: Arc<Project>,
        target: BoardTarget,
        revision: u64,
        query: Arc<ClearanceQuery>,
        params: Arc<Value>,
        report_budget: usize,
    ) -> Self {
        Self { work: Box::pin(async move { prepare(&snapshot, target, revision, &query, &params, report_budget).await }), completed: 0 }
    }

    /// Consume at most `budget` logical units, keeping planner state between polls.
    pub(super) fn step(&mut self, budget: usize) -> Option<Result<PreparedClip, CommandError>> {
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            match self.work.as_mut().poll(&mut context) {
                Poll::Ready(result) => return Some(result),
                Poll::Pending => self.completed = self.completed.saturating_add(1),
            }
        }
        None
    }

    /// Completed planning units for progress reporting.
    pub(super) fn completed(&self) -> usize {
        self.completed
    }
}

/// Plan dangling-track clipping against one immutable snapshot and prepared clearance query,
/// yielding regularly for responsive cancellation.
async fn prepare(
    snapshot: &Arc<Project>,
    target: BoardTarget,
    revision: u64,
    query: &ClearanceQuery,
    params: &Value,
    report_budget: usize,
) -> Result<PreparedClip, CommandError> {
    let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("Unknown board".into()))?;
    // Filled-area contacts cannot be represented by a track-only edit and a stale fill
    // must not be used as electrical proof. This slice works on routed copper only.
    if !view.zones().is_empty() {
        return Err(CommandError::Unavailable("Dangling-end clipping does not yet model copper zones.".into()));
    }
    let selected = super::ids(params, "tracks", |id| view.tracks().binary_search_by_key(id, |track| track.id).is_ok())?;
    if selected.is_empty() || selected.len() > SELECTION_LIMIT {
        return Err(CommandError::InvalidParams(format!("Select 1 to {SELECTION_LIMIT} straight track segments.")));
    }
    let drop = clipping_plan(query, view.tracks(), &selected).await?;
    let before: Vec<_> =
        drop.iter().filter_map(|id| view.tracks().binary_search_by_key(id, |track| track.id).ok().map(|pos| view.tracks()[pos].inspect())).collect();
    let locked: Vec<_> = selected
        .iter()
        .filter(|id| view.tracks().binary_search_by_key(id, |track| track.id).ok().is_some_and(|pos| view.tracks()[pos].locked))
        .copied()
        .collect();
    let report = json!({"board":target.board,"before":before,"after":[],"removed":drop,"locked_count":locked.len(),"locked":locked,"changed":!drop.is_empty()});
    yield_unit().await;
    if !report_fits(&report, report_budget) {
        return Err(CommandError::CapExceeded("Clip report exceeds 1 MiB; select fewer tracks.".into()));
    }
    // Build the candidate for both preview and apply so shared size and lock validation run identically.
    let candidate = if drop.is_empty() {
        None
    } else {
        let lands = lands(view);
        let before = build_islands_resumable(&lands, view.tracks(), view.vias()).await;
        let mut next = (**snapshot).clone();
        let board = Arc::make_mut(&mut next.board);
        board.tracks.retain(|t| !drop.contains(&t.id));
        let after = build_islands_resumable(&lands, &board.tracks, &board.vias).await;
        if !same_partition(&before, &after, &drop) {
            return Err(CommandError::Unavailable("Clipping would change surviving copper connectivity.".into()));
        }
        protect_locked(snapshot, &next)?;
        Some(next)
    };
    let envelope = json!({"revision": revision, "clip_dangling_tracks": report});
    Ok(PreparedClip { candidate, report: envelope })
}

impl Session {
    /// `pcb.clip_dangling_tracks`: remove the definite dangling leaves among 1-2048 selected
    /// straight tracks (see [`clipping_plan`]) through the shared copper preparation job.
    ///
    /// Refuses a stale revision, a board with copper zones (arcs and teardrops are refused by
    /// command validation), unknown or duplicate track IDs, an over-limit contact search, and
    /// a report over 1 MiB. Before publishing, it requires every surviving pad, via and track
    /// to keep its exact copper-island partition ([`same_partition`]) and locked copper to be
    /// unchanged. `dry_run` returns the same report without changing the session; otherwise
    /// a non-empty clip is one undo step. With nothing to clip, `changed` is false and the
    /// revision and history stay the same.
    pub(crate) fn clip_dangling_tracks(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.clip_dangling_tracks_within(params, CLIP_REPORT_MAX_BYTES)
    }

    /// [`Self::clip_dangling_tracks`] with an explicit report byte budget.
    pub(crate) fn clip_dangling_tracks_within(&mut self, params: &Value, report_budget: usize) -> Result<Value, CommandError> {
        let mut job = self.prepare_clip_dangling_tracks_within(params, report_budget)?;
        while !job.step(1024) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Clip preparation returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Clip preparation returned no report.".into()))
    }
}
