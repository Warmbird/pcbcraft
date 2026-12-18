//! Read-only comparison of routed track widths with declared impedance profile widths.
//!
//! The caller binds nets to profiles by naming one copper object on each net. Every track on a
//! bound net is compared with the width its profile declares for the track's copper layer. The
//! result says only whether routed geometry matches the declared geometry; it never claims that
//! an impedance was calculated or verified.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::Profile;
use crate::board::clearance::{BoardGeometry, ObjectKind};
use crate::board::pad_groups::DirectPadTies;
use crate::board::track::{Copper, IslandBuilder, Land, lands_from_footprints};
use crate::board::view::ProjectionIndex;
use crate::board::work::{Progress, Source};
use crate::{CommandError, Session, schematic::Point};

/// Read-only command comparing routed track widths on bound nets with declared impedance profile widths.
pub const CHECK_WIDTHS: &str = "pcb.check_impedance_widths";
/// Copper-to-profile bindings accepted per request.
pub(crate) const MAX_BINDINGS: usize = 64;
/// Longest copper address accepted in a binding, in characters.
pub(crate) const MAX_COPPER_ADDRESS: usize = 200;
/// Findings listed per report; `total_findings` still counts every finding.
const MAX_LISTED: usize = 1000;

/// One request-local binding: the net of `copper` uses `profile`.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    copper: String,
    #[serde(deserialize_with = "super::profiles::profile_id")]
    profile: Uuid,
}

/// Why a routed segment on a bound net does not conform. Serialized names are stable for MCP clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    /// The segment width differs from the width the profile declares for its layer.
    WidthMismatch,
    /// The profile has no row for the segment's copper layer.
    LayerNotInProfile,
    /// The profile row for the segment's layer declares no width.
    WidthNotDeclared,
    /// The segment's copper joins several intended nets, so its profile is not decided.
    AmbiguousNet,
}

/// One non-conforming routed segment with its measured and, when declared, required width.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub kind: FindingKind,
    pub track: Uuid,
    pub layer: Uuid,
    /// Display name of the segment's net; equal names do not imply equal nets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<String>,
    /// The bound profile, absent when the segment's net is ambiguous.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<Uuid>,
    pub measured_width_nm: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_width_nm: Option<i64>,
    /// Segment midpoint in board nanometers.
    pub at: Point,
    pub message: String,
}

/// Publish the binding array shape; profile existence and net resolution are checked by the handler.
pub(crate) fn bindings_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_BINDINGS,"items":{
        "type":"object","additionalProperties":false,"required":["copper","profile"],"properties":{
            "copper":super::profiles::text_schema(MAX_COPPER_ADDRESS),
            "profile":super::profiles::uuid_schema()
        }
    }})
}

/// Parse 1 to `MAX_BINDINGS` binding objects, refusing non-object rows, unknown fields,
/// padded/control/oversized addresses and non-hyphenated or nil profile UUIDs so runtime
/// validation matches the published schema.
pub(crate) fn parse_bindings(value: &Value) -> Result<Vec<Binding>, CommandError> {
    let rows = value
        .as_array()
        .filter(|rows| (1..=MAX_BINDINGS).contains(&rows.len()))
        .ok_or_else(|| CommandError::InvalidParams(format!("bindings must list 1 to {MAX_BINDINGS} copper-to-profile bindings")))?;
    // Serde's derived struct reader also accepts positional JSON arrays; the contract requires objects.
    if rows.iter().any(|row| !row.is_object()) {
        return Err(CommandError::InvalidParams("each copper-to-profile binding must be an object".into()));
    }
    let bindings =
        rows.iter().map(Binding::deserialize).collect::<Result<Vec<_>, _>>().map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    if bindings.iter().any(|binding| {
        let copper = &binding.copper;
        copper.is_empty() || copper.trim() != copper || copper.chars().count() > MAX_COPPER_ADDRESS || copper.chars().any(char::is_control)
    }) {
        return Err(CommandError::InvalidParams(format!(
            "each binding needs a copper address of 1 to {MAX_COPPER_ADDRESS} characters with no padding or controls, and a non-nil hyphenated profile UUID"
        )));
    }
    Ok(bindings)
}

/// Decide one bound segment against its indexed profile layer map; `None` means the geometry conforms.
fn compare_layer(layers: &HashMap<Uuid, Option<i64>>, layer: Uuid, width_nm: i64) -> Option<(FindingKind, Option<i64>)> {
    match layers.get(&layer) {
        None => Some((FindingKind::LayerNotInProfile, None)),
        Some(None) => Some((FindingKind::WidthNotDeclared, None)),
        Some(Some(required)) if *required != width_nm => Some((FindingKind::WidthMismatch, Some(*required))),
        Some(Some(_)) => None,
    }
}

/// Overflow-safe segment midpoint in board nanometers.
fn segment_midpoint(start: Point, end: Point) -> Point {
    Point { x_nm: start.x_nm.midpoint(end.x_nm), y_nm: start.y_nm.midpoint(end.y_nm) }
}

/// Human-readable finding text using the same integer nanometers as the width comparison.
fn message(kind: FindingKind, profile: Option<&Profile>, measured: i64, required: Option<i64>) -> String {
    let name = profile.map_or("", |profile| profile.name.as_str());
    match (kind, required) {
        (FindingKind::WidthMismatch, Some(required)) => {
            format!("Track width {measured} nm differs from the {required} nm declared by profile {name}")
        }
        (FindingKind::LayerNotInProfile, _) => format!("Profile {name} declares no row for this copper layer"),
        (FindingKind::WidthNotDeclared, _) | (FindingKind::WidthMismatch, None) => format!("Profile {name} declares no width for this copper layer"),
        (FindingKind::AmbiguousNet, _) => "Track copper joins distinct intended nets, so its profile is not decided".to_owned(),
    }
}

/// Resumable read-only comparison of routed track widths with declared impedance profile widths.
/// Dropping the job cancels unfinished work without publishing a partial report or editing the session.
pub struct WidthCheckJob {
    source: Source,
    bindings: Vec<Binding>,
    wanted_copper: HashSet<String>,
    matched_copper: HashMap<String, usize>,
    matched_nodes: HashMap<usize, BTreeSet<usize>>,
    phase: u8,
    cursor: usize,
    /// The accepted terminal index, built on the first projection batch and kept for the rest.
    projection: ProjectionIndex,
    lands: Vec<Land>,
    builder: Option<IslandBuilder>,
    copper: Copper,
    members: Vec<Vec<usize>>,
    geometry: Option<Arc<BoardGeometry>>,
    bound: HashMap<usize, Uuid>,
    resolved: Vec<Value>,
    profile_widths: HashMap<Uuid, (usize, HashMap<Uuid, Option<i64>>)>,
    checked: usize,
    total_findings: usize,
    findings: BTreeMap<(Uuid, FindingKind), Finding>,
    result: Option<Result<Value, CommandError>>,
}

impl WidthCheckJob {
    /// Board and revision captured at admission.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Stage-local progress, available without waiting on worker completion.
    pub fn progress(&self) -> Progress {
        let stage = [
            "Preparing board",
            "Copper contacts",
            "Pad contacts",
            "Finding bound copper",
            "Resolving nets",
            "Checking track widths",
            "Finishing report",
            "Complete",
        ];
        let count = self
            .geometry
            .as_ref()
            .map_or_else(|| self.lands.len() + self.source.snapshot.board.tracks.len() + self.source.snapshot.board.vias.len(), |g| g.items.len());
        let total = match self.phase {
            0 => self.source.snapshot.board.footprints.len(),
            1 => count.saturating_mul(count.saturating_sub(1)) / 2,
            2 => self.lands.len().saturating_mul(self.lands.len().saturating_sub(1)) / 2,
            3 => self.geometry.as_ref().map_or(1, |geometry| geometry.items.len().max(1)),
            4 => self.geometry.as_ref().map_or(1, |geometry| geometry.members.len().max(1)),
            5 => self.source.snapshot.board.tracks.len().max(1),
            _ => 1,
        };
        let completed = match self.phase {
            0..=5 => self.cursor.min(total),
            7 => 1,
            _ => 0,
        };
        Progress { stage: stage[self.phase.min(7) as usize], completed, total }
    }

    /// Advance at most `budget` units, yielding between board projection, binding lookup,
    /// membership resolution and track comparison phases. A zero budget does no work.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.result.is_some() {
            return true;
        }
        if budget == 0 {
            return false;
        }
        let Some(view) = self.source.snapshot.board_view(self.source.target) else {
            self.result = Some(Err(CommandError::Unavailable("Board unavailable.".into())));
            self.phase = 7;
            return true;
        };
        match self.phase {
            0 => {
                if self.cursor == 0
                    && let Err(message) = view.require_post_machining_support().and_then(|()| view.require_pad_group_drc_support())
                {
                    self.result = Some(Err(CommandError::Unavailable(message)));
                    self.phase = 7;
                    return true;
                }
                let chunk = budget.min(32);
                self.lands.extend(lands_from_footprints(view.footprints_batch(&mut self.projection, self.cursor, chunk)));
                self.cursor = self.cursor.saturating_add(chunk);
                if self.cursor < self.source.snapshot.board.footprints.len() {
                    return false;
                }
                if let Err(message) = self.lands.iter().try_for_each(Land::validate_material) {
                    self.result = Some(Err(CommandError::Unavailable(message)));
                    self.phase = 7;
                    return true;
                }
                self.builder = Some(IslandBuilder::new(&self.lands, view.tracks(), view.vias()));
                self.cursor = 0;
                self.phase = 1;
                false
            }
            1 => {
                if !self.builder.as_mut().is_some_and(|builder| builder.step(budget)) {
                    self.cursor = self.cursor.saturating_add(budget);
                    return false;
                }
                if let Some(builder) = self.builder.take() {
                    (self.copper, self.members) = builder.finish(&self.lands, view.tracks(), view.vias());
                }
                let ties = DirectPadTies::capture(view);
                self.builder = Some(
                    IslandBuilder::pad_contacts(&self.lands, view.tracks(), view.vias(), &self.members).with_direct_pad_ties(&self.lands, &ties),
                );
                self.cursor = 0;
                self.phase = 2;
                false
            }
            2 => {
                if !self.builder.as_mut().is_some_and(|builder| builder.step_pads(self.lands.len(), budget)) {
                    self.cursor = self.cursor.saturating_add(budget);
                    return false;
                }
                if let Some(builder) = self.builder.take() {
                    let (_, merged) = builder.finish(&self.lands, view.tracks(), view.vias());
                    self.geometry = Some(Arc::new(BoardGeometry::from_contacts(
                        view,
                        std::mem::take(&mut self.lands),
                        std::mem::take(&mut self.copper),
                        std::mem::take(&mut self.members),
                        merged,
                    )));
                }
                self.cursor = 0;
                self.phase = 3;
                false
            }
            3 => {
                let Some(geometry) = self.geometry.as_ref() else {
                    self.result = Some(Err(CommandError::Unavailable("Board geometry unavailable.".into())));
                    self.phase = 7;
                    return true;
                };
                let end = self.cursor.saturating_add(budget).min(geometry.items.len());
                for (offset, item) in geometry.items[self.cursor..end].iter().enumerate() {
                    if !item.mechanical && !matches!(item.kind, ObjectKind::Other) && self.wanted_copper.contains(item.name.as_str()) {
                        self.matched_copper.entry(item.name.clone()).or_insert(self.cursor + offset);
                    }
                }
                self.cursor = end;
                if self.matched_copper.len() < self.wanted_copper.len() && self.cursor < geometry.items.len() {
                    return false;
                }
                for binding in &self.bindings {
                    let Some(&index) = self.matched_copper.get(binding.copper.as_str()) else {
                        self.result = Some(Err(CommandError::NotFound(format!("Unknown copper object {}.", binding.copper))));
                        self.phase = 7;
                        return true;
                    };
                    let initial = geometry.items.get(index).map(|item| item.intended_nets.iter().copied().collect()).unwrap_or_default();
                    self.matched_nodes.entry(index).or_insert(initial);
                }
                self.cursor = 0;
                self.phase = 4;
                false
            }
            4 => {
                let Some(geometry) = self.geometry.as_ref() else {
                    self.result = Some(Err(CommandError::Unavailable("Board geometry unavailable.".into())));
                    self.phase = 7;
                    return true;
                };
                let end = self.cursor.saturating_add(budget).min(geometry.members.len());
                for nodes in &geometry.members[self.cursor..end] {
                    if nodes.iter().any(|node| self.matched_nodes.contains_key(node)) {
                        let group: BTreeSet<usize> =
                            nodes.iter().filter_map(|node| geometry.items.get(*node)).flat_map(|item| item.intended_nets.iter().copied()).collect();
                        for node in nodes {
                            if let Some(entry) = self.matched_nodes.get_mut(node) {
                                entry.extend(group.iter().copied());
                            }
                        }
                    }
                }
                self.cursor = end;
                if self.cursor < geometry.members.len() {
                    return false;
                }
                for binding in &self.bindings {
                    let Some(&index) = self.matched_copper.get(binding.copper.as_str()) else {
                        self.result = Some(Err(CommandError::NotFound(format!("Unknown copper object {}.", binding.copper))));
                        self.phase = 7;
                        return true;
                    };
                    let candidates: Vec<usize> = self.matched_nodes.get(&index).map(|set| set.iter().copied().collect()).unwrap_or_default();
                    let net = match candidates.as_slice() {
                        [net] => *net,
                        [] => {
                            self.result = Some(Err(CommandError::InvalidParams(format!("Copper {} has no intended net to bind.", binding.copper))));
                            self.phase = 7;
                            return true;
                        }
                        _ => {
                            self.result = Some(Err(CommandError::Unavailable(format!(
                                "Copper {} joins distinct intended nets. Resolve its connectivity before checking.",
                                binding.copper
                            ))));
                            self.phase = 7;
                            return true;
                        }
                    };
                    if self.bound.insert(net, binding.profile).is_some_and(|previous| previous != binding.profile) {
                        self.result = Some(Err(CommandError::InvalidParams("Two bindings give one net different impedance profiles.".into())));
                        self.phase = 7;
                        return true;
                    }
                    let net_name = geometry.items.get(index).and_then(|item| item.net.clone());
                    self.resolved.push(json!({"copper":binding.copper,"profile":binding.profile,"net":net_name}));
                }
                self.cursor = 0;
                self.phase = 5;
                false
            }
            5 => {
                let Some(geometry) = self.geometry.as_ref() else {
                    self.result = Some(Err(CommandError::Unavailable("Board geometry unavailable.".into())));
                    self.phase = 7;
                    return true;
                };
                let tracks = view.tracks();
                let track_start = geometry.lands.len();
                let profiles = self.source.snapshot.impedance_profiles();
                let end = self.cursor.saturating_add(budget).min(tracks.len());
                for (offset, track) in tracks[self.cursor..end].iter().enumerate() {
                    let Some(item) = geometry.items.get(track_start + self.cursor + offset).filter(|item| item.kind == ObjectKind::Track) else {
                        continue;
                    };
                    let mut first_profile: Option<Uuid> = None;
                    for net in &item.intended_nets {
                        if let Some(&pid) = self.bound.get(net) {
                            first_profile = Some(match first_profile {
                                Some(previous) if previous < pid => previous,
                                _ => pid,
                            });
                        }
                    }
                    let Some(first) = first_profile else {
                        continue;
                    };
                    self.checked += 1;
                    let (kind, profile, required) = if item.intended_nets.len() > 1 {
                        (FindingKind::AmbiguousNet, None, None)
                    } else if let Some((profile_index, layers)) = self.profile_widths.get(&first) {
                        let profile = profiles.get(*profile_index);
                        match compare_layer(layers, track.layer, track.width_nm) {
                            Some((kind, required)) => (kind, profile, required),
                            None => continue,
                        }
                    } else {
                        continue;
                    };
                    self.total_findings += 1;
                    let key = (track.id, kind);
                    if self.findings.len() == MAX_LISTED {
                        if self.findings.last_key_value().is_some_and(|(last, _)| key >= *last) {
                            continue;
                        }
                        self.findings.pop_last();
                    }
                    self.findings.insert(
                        key,
                        Finding {
                            kind,
                            track: track.id,
                            layer: track.layer,
                            net: item.net.clone(),
                            profile: profile.map(|profile| profile.id),
                            measured_width_nm: track.width_nm,
                            required_width_nm: required,
                            at: segment_midpoint(track.start, track.end),
                            message: message(kind, profile, track.width_nm, required),
                        },
                    );
                }
                self.cursor = end;
                if self.cursor < tracks.len() {
                    return false;
                }
                self.phase = 6;
                false
            }
            _ => {
                let total = self.total_findings;
                let listed: Vec<_> = std::mem::take(&mut self.findings).into_values().collect();
                let checked = self.checked;
                let (status, summary) = match (checked, total) {
                    (0, _) => ("no_bound_copper", "No routed segment is on a bound net.".to_owned()),
                    (_, 0) => (
                        "geometry_conforms",
                        "Geometry conforms: routed widths match the declared profile widths. Impedance is not calculated or verified.".to_owned(),
                    ),
                    _ => (
                        "geometry_differs",
                        format!(
                            "{total} of {checked} routed segments need review. See findings for width or connectivity details. Impedance is not calculated or verified."
                        ),
                    ),
                };
                self.result = Some(Ok(json!({"revision":self.source.revision(),"impedance_width_check":{
                    "board":self.source.target(),"basis":"declared_dimensions","status":status,"summary":summary,
                    "checked_tracks":checked,"conforming_tracks":checked.saturating_sub(total),"total_findings":total,
                    "findings":listed,"bindings":self.resolved
                }})));
                self.phase = 7;
                true
            }
        }
    }

    /// Consume the completed width-check report or engine refusal once.
    pub fn take_result(&mut self) -> Result<Option<Value>, CommandError> {
        self.result.take().transpose()
    }

    /// Drive the identical resumable comparison to completion for synchronous callers.
    pub fn finish(mut self) -> Result<Value, CommandError> {
        while !self.step(256) {}
        self.take_result()?.ok_or_else(|| CommandError::Unavailable("impedance width check did not return a result".into()))
    }
}

impl Session {
    /// Validate scope, board, parameters and profile IDs without running geometry projection,
    /// returning a resumable read-only job for background workers and synchronous hosts alike.
    pub fn prepare_impedance_width_check(&self, params: &Value) -> Result<WidthCheckJob, CommandError> {
        self.authorize_command(CHECK_WIDTHS)?;
        self.validate_project_command(CHECK_WIDTHS, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = snapshot.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        view.require_linear_copper().map_err(CommandError::Unavailable)?;
        let bindings = parse_bindings(&params["bindings"])?;
        let profiles = snapshot.impedance_profiles();
        let mut profile_widths = HashMap::with_capacity(profiles.len());
        for (index, profile) in profiles.iter().enumerate() {
            let layers = profile.layers.iter().map(|row| (row.signal, row.dimensions.as_ref().map(|d| i64::from(d.width_nm)))).collect();
            profile_widths.insert(profile.id, (index, layers));
        }
        if let Some(binding) = bindings.iter().find(|binding| !profile_widths.contains_key(&binding.profile)) {
            return Err(CommandError::NotFound(format!("Unknown impedance profile {}.", binding.profile)));
        }
        let wanted_copper: HashSet<String> = bindings.iter().map(|binding| binding.copper.clone()).collect();
        let cached = self.cached_board_geometry(&snapshot, target);
        let phase = if cached.is_some() { 3 } else { 0 };
        let effective = view.effective_rules();
        let source = Source {
            fill_authority: snapshot.fill_authority(),
            fill_slot_stamp: None,
            snapshot,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            target,
            effective,
        };
        Ok(WidthCheckJob {
            source,
            bindings,
            wanted_copper,
            matched_copper: HashMap::new(),
            matched_nodes: HashMap::new(),
            phase,
            cursor: 0,
            projection: ProjectionIndex::default(),
            lands: Vec::new(),
            builder: None,
            copper: Copper::default(),
            members: Vec::new(),
            geometry: cached,
            bound: HashMap::new(),
            resolved: Vec::new(),
            profile_widths,
            checked: 0,
            total_findings: 0,
            findings: BTreeMap::new(),
            result: None,
        })
    }

    /// Compare every track on a bound net with its profile's declared width for the track's layer.
    /// Reads one board snapshot and changes nothing: no revision, history or selection change.
    /// Refuses unknown profiles or copper, copper without exactly one intended net, conflicting
    /// profiles for one net, and boards with arcs or teardrops (their copper is not projected).
    pub(crate) fn impedance_width_check(&self, params: &Value) -> Result<Value, CommandError> {
        self.prepare_impedance_width_check(params)?.finish()
    }
}

pub mod worker;

#[cfg(test)]
mod tests;
