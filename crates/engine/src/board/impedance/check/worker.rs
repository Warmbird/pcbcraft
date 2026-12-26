//! Ephemeral width-check transport. The editor streams only the copper, pad, profile and
//! connectivity inputs needed for this request in bounded per-step batches; only the worker
//! reconstructs the read-only snapshot and runs projection, membership resolution and reporting.
use super::*;
use crate::Project;
use crate::board::definition::{self, FootprintDefinition, RectPad};
use crate::board::identity::{Ownership, Registration};
use crate::board::impedance::{Layer as ProfileLayer, Target as ProfileTarget};
use crate::board::local_nets::{LocalNets, Row as LocalNetRow};
use crate::board::padstack::{CopperOverride, LandGeometry, LayerFeature, OffsetLand, PadStack};
use crate::board::setup::{BoardSetup, Layer as SetupLayer, Stackup, Stratum, ThicknessBasis};
use crate::board::track::{Track, Via};
use crate::board::update::{Baseline, NetOrigin, NetState, PartInstanceState, SourceCapture, TerminalKey};
use crate::board::{Board, Footprint};
use crate::library::parts::PadIds;
use crate::schematic::{ElectricalType, PartInstance, PinDefinition, SymbolDefinition, SymbolPlacement, SymbolUnit, Terminal, Wire, WireEndpoint};
use crate::sheets::SchematicSheet;
use std::ops::Bound;

/// Stream channel key carried over the existing chunked worker transport.
const STREAM: &str = "width";
/// Maximum atomic input units encoded on the editor thread in one poll step.
/// Base and opposite lands, process features, copper overrides and paste openings are emitted
/// one per record and charged by their
/// nested polygon/compound point weight; a single atomic `PadShape::Compound` land has a schema
/// ceiling of 64 primitives * 64 points = 4,096 points (`compound_pad.rs`) and occupies a step on
/// its own when it exceeds `STEP_ITEMS`, so one step never multiplies that ceiling by `STEP_ITEMS`.
const STEP_ITEMS: usize = 32;
/// Maximum UTF-8 bytes copied across the worker boundary in one poll step.
const CHUNK_BYTES: usize = 64 * 1024;

type SymDefKey = (String, String, u32);

/// Input preparation yields after at most `STEP_ITEMS` atomic items (including individual
/// footprint pads, pad-stack overrides and symbol pins; at most one compound land of up to 4,096
/// points when a single atomic land exceeds `STEP_ITEMS`) and sends at most `CHUNK_BYTES` per call.
pub struct Upload {
    project: Arc<Project>,
    phase: u8,
    index: usize,
    subphase: u8,
    sub_index: usize,
    key_cursor: Option<String>,
    id_cursor: Option<u64>,
    /// Board-local nets or explicit via assignments make copper intent depend on the net
    /// registry and schematic, so those inputs are streamed even for baselined boards.
    needs_intent: bool,
    override_pad_stream: Option<PadStream>,
    wanted_fp_defs: BTreeSet<definition::Key>,
    current_fp_def: Option<FpDefStream>,
    wanted_sym_defs: BTreeMap<SymDefKey, Arc<SymbolDefinition>>,
    current_sym_def: Option<SymDefStream>,
    wire_bend_cursor: Option<usize>,
    pending: Vec<u8>,
    offset: usize,
    done: bool,
    #[cfg(test)]
    last_step_units: usize,
    #[cfg(test)]
    last_step_pads: usize,
}

#[derive(Default)]
struct PadStream {
    /// Opposite copper, four single process features, then the three variable-length lists.
    stage: u8,
    offset: usize,
}

struct FpDefStream {
    key: definition::Key,
    /// 0: non_plated_holes, 1: mechanical_slots, 2: user_layers, 3: layer_artwork,
    /// 4: net_ties, 5: jumper_groups, 6: outline_cutouts, 7: outline_segments, 8: pads.
    stage: u8,
    index: usize,
    inner_index: usize,
    inner_started: bool,
    pad_stream: Option<PadStream>,
}

impl FpDefStream {
    fn new(key: definition::Key) -> Self {
        Self { key, stage: 0, index: 0, inner_index: 0, inner_started: false, pad_stream: None }
    }
}

struct SymDefStream {
    def: Arc<SymbolDefinition>,
    pin_index: usize,
    unit_index: usize,
    unit_pin_index: usize,
    unit_header_sent: bool,
}

impl WidthCheckJob {
    /// Start an isolated request without projecting geometry or walking the captured project.
    pub fn worker_upload(&self) -> (String, Upload) {
        let params = json!({"board":self.source.target().board,"bindings":self.bindings});
        let upload = Upload {
            project: self.source.snapshot.clone(),
            phase: 0,
            index: 0,
            subphase: 0,
            sub_index: 0,
            key_cursor: None,
            id_cursor: None,
            needs_intent: false,
            override_pad_stream: None,
            wanted_fp_defs: BTreeSet::new(),
            current_fp_def: None,
            wanted_sym_defs: BTreeMap::new(),
            current_sym_def: None,
            wire_bend_cursor: None,
            pending: Vec::new(),
            offset: 0,
            done: false,
            #[cfg(test)]
            last_step_units: 0,
            #[cfg(test)]
            last_step_pads: 0,
        };
        (params.to_string(), upload)
    }

    /// The dedicated worker belongs to this request. Keep the editor's captured revision, not
    /// the fresh worker session's opening revision; the host still checks publication authority.
    pub fn worker_response(&self, response: &str) -> Result<Result<Value, CommandError>, String> {
        let response: Result<Value, Refusal> = serde_json::from_str(response).map_err(|e| e.to_string())?;
        Ok(response
            .map(|mut value| {
                value["revision"] = json!(self.source.revision());
                value
            })
            .map_err(|error| match error {
                Refusal::Missing(text) => CommandError::NotFound(text),
                Refusal::Invalid(text) => CommandError::InvalidParams(text),
                Refusal::Unavailable(text) => CommandError::Unavailable(text),
            }))
    }
}

impl Upload {
    /// Encode at most `STEP_ITEMS` atomic width-input records or flush at most `CHUNK_BYTES`.
    pub fn step(&mut self, send: impl FnOnce(&str, &[u8]) -> Result<(), String>) -> Result<bool, String> {
        #[cfg(test)]
        {
            self.last_step_units = 0;
            self.last_step_pads = 0;
        }
        if self.offset < self.pending.len() {
            return self.flush_chunk(send);
        }
        if self.done {
            return Ok(true);
        }
        let mut budget = STEP_ITEMS;
        while budget > 0 && self.pending.len() < CHUNK_BYTES && !self.done {
            let (cost, pads) = self.encode_one(budget)?;
            if cost == 0 {
                debug_assert!(budget < STEP_ITEMS, "worker upload deferred without making progress");
                break;
            }
            debug_assert!(cost <= budget, "worker upload step exceeded remaining budget: used={cost}, budget={budget}");
            budget = budget.saturating_sub(cost);
            #[cfg(test)]
            {
                self.last_step_units += cost;
                self.last_step_pads += pads;
            }
            let _ = pads;
        }
        if self.offset < self.pending.len() {
            return self.flush_chunk(send);
        }
        Ok(self.done)
    }

    #[cfg(test)]
    pub(crate) fn last_step_units(&self) -> usize {
        self.last_step_units
    }

    #[cfg(test)]
    pub(crate) fn last_step_pads(&self) -> usize {
        self.last_step_pads
    }

    fn flush_chunk(&mut self, send: impl FnOnce(&str, &[u8]) -> Result<(), String>) -> Result<bool, String> {
        let mut end = (self.offset + CHUNK_BYTES).min(self.pending.len());
        if end < self.pending.len() {
            while end > self.offset && (self.pending[end] & 0xC0) == 0x80 {
                end -= 1;
            }
        }
        send(STREAM, &self.pending[self.offset..end])?;
        self.offset = end;
        if self.offset == self.pending.len() {
            self.pending.clear();
            self.offset = 0;
        }
        Ok(self.done && self.pending.is_empty())
    }

    fn push_record(&mut self, record: &WireRecord) -> Result<(), String> {
        serde_json::to_writer(&mut self.pending, record).map_err(|e| e.to_string())?;
        self.pending.push(b'\n');
        Ok(())
    }

    fn encode_fp_def_step(&mut self, budget: usize) -> Result<(usize, usize), String> {
        let Some(mut stream) = self.current_fp_def.take() else {
            return Ok((1, 0));
        };
        let Some(def) = self.project.board.definitions.get(&stream.key).cloned() else {
            return Ok((1, 0));
        };
        loop {
            match stream.stage {
                0 => {
                    if stream.index < def.non_plated_holes.len() {
                        let end = (stream.index + budget).min(def.non_plated_holes.len());
                        let chunk = def.non_plated_holes[stream.index..end].to_vec();
                        let cost = chunk.len();
                        stream.index = end;
                        self.current_fp_def = Some(stream);
                        self.push_record(&WireRecord::FootprintDefNonPlatedHoles(chunk))?;
                        return Ok((cost, 0));
                    }
                    stream.stage = 1;
                    stream.index = 0;
                }
                1 => {
                    if stream.index < def.mechanical_slots.len() {
                        let end = (stream.index + budget).min(def.mechanical_slots.len());
                        let chunk = def.mechanical_slots[stream.index..end].to_vec();
                        let cost = chunk.len();
                        stream.index = end;
                        self.current_fp_def = Some(stream);
                        self.push_record(&WireRecord::FootprintDefMechanicalSlots(chunk))?;
                        return Ok((cost, 0));
                    }
                    stream.stage = 2;
                    stream.index = 0;
                }
                2 => {
                    if stream.index < def.user_layers.len() {
                        let end = (stream.index + budget).min(def.user_layers.len());
                        let chunk = def.user_layers[stream.index..end].to_vec();
                        let cost = chunk.len();
                        stream.index = end;
                        self.current_fp_def = Some(stream);
                        self.push_record(&WireRecord::FootprintDefUserLayers(chunk))?;
                        return Ok((cost, 0));
                    }
                    stream.stage = 3;
                    stream.index = 0;
                }
                3 => {
                    if stream.index < def.layer_artwork.len() {
                        let end = (stream.index + budget).min(def.layer_artwork.len());
                        let chunk = def.layer_artwork[stream.index..end].to_vec();
                        let cost = chunk.len();
                        stream.index = end;
                        self.current_fp_def = Some(stream);
                        self.push_record(&WireRecord::FootprintDefLayerArtwork(chunk))?;
                        return Ok((cost, 0));
                    }
                    stream.stage = 4;
                    stream.index = 0;
                    stream.inner_index = 0;
                    stream.inner_started = false;
                }
                4 => {
                    if let Some(group) = def.net_ties.get(stream.index) {
                        if !stream.inner_started {
                            stream.inner_started = true;
                            stream.inner_index = 0;
                            self.current_fp_def = Some(stream);
                            self.push_record(&WireRecord::FootprintDefNetTieHeader { id: group.id.clone() })?;
                            return Ok((1, 0));
                        }
                        if stream.inner_index < group.pads.len() {
                            let end = (stream.inner_index + budget).min(group.pads.len());
                            let chunk = group.pads[stream.inner_index..end].to_vec();
                            let cost = chunk.len();
                            stream.inner_index = end;
                            if stream.inner_index >= group.pads.len() {
                                stream.index += 1;
                                stream.inner_started = false;
                                stream.inner_index = 0;
                            }
                            self.current_fp_def = Some(stream);
                            self.push_record(&WireRecord::FootprintDefNetTiePads(chunk))?;
                            return Ok((cost, 0));
                        }
                        stream.index += 1;
                        stream.inner_started = false;
                        stream.inner_index = 0;
                        self.current_fp_def = Some(stream);
                        return Ok((1, 0));
                    }
                    stream.stage = 5;
                    stream.index = 0;
                    stream.inner_index = 0;
                    stream.inner_started = false;
                }
                5 => {
                    if let Some(group) = def.jumper_groups.get(stream.index) {
                        if !stream.inner_started {
                            stream.inner_started = true;
                            stream.inner_index = 0;
                            self.current_fp_def = Some(stream);
                            self.push_record(&WireRecord::FootprintDefJumperGroupHeader { id: group.id.clone() })?;
                            return Ok((1, 0));
                        }
                        if stream.inner_index < group.pads.len() {
                            let end = (stream.inner_index + budget).min(group.pads.len());
                            let chunk = group.pads[stream.inner_index..end].to_vec();
                            let cost = chunk.len();
                            stream.inner_index = end;
                            if stream.inner_index >= group.pads.len() {
                                stream.index += 1;
                                stream.inner_started = false;
                                stream.inner_index = 0;
                            }
                            self.current_fp_def = Some(stream);
                            self.push_record(&WireRecord::FootprintDefJumperGroupPads(chunk))?;
                            return Ok((cost, 0));
                        }
                        stream.index += 1;
                        stream.inner_started = false;
                        stream.inner_index = 0;
                        self.current_fp_def = Some(stream);
                        return Ok((1, 0));
                    }
                    stream.stage = 6;
                    stream.index = 0;
                    stream.inner_index = 0;
                    stream.inner_started = false;
                }
                6 => {
                    if let Some(points) = def.outline_cutouts.get(stream.index) {
                        if !stream.inner_started {
                            stream.inner_started = true;
                            stream.inner_index = 0;
                            self.current_fp_def = Some(stream);
                            self.push_record(&WireRecord::FootprintDefOutlineCutoutHeader)?;
                            return Ok((1, 0));
                        }
                        if stream.inner_index < points.len() {
                            let end = (stream.inner_index + budget).min(points.len());
                            let chunk = points[stream.inner_index..end].to_vec();
                            let cost = chunk.len();
                            stream.inner_index = end;
                            if stream.inner_index >= points.len() {
                                stream.index += 1;
                                stream.inner_started = false;
                                stream.inner_index = 0;
                            }
                            self.current_fp_def = Some(stream);
                            self.push_record(&WireRecord::FootprintDefOutlineCutoutPoints(chunk))?;
                            return Ok((cost, 0));
                        }
                        stream.index += 1;
                        stream.inner_started = false;
                        stream.inner_index = 0;
                        self.current_fp_def = Some(stream);
                        return Ok((1, 0));
                    }
                    stream.stage = 7;
                    stream.index = 0;
                    stream.inner_index = 0;
                    stream.inner_started = false;
                }
                7 => {
                    if let Some(points) = def.outline_segments.get(stream.index) {
                        if !stream.inner_started {
                            stream.inner_started = true;
                            stream.inner_index = 0;
                            self.current_fp_def = Some(stream);
                            self.push_record(&WireRecord::FootprintDefOutlineSegmentHeader)?;
                            return Ok((1, 0));
                        }
                        if stream.inner_index < points.len() {
                            let end = (stream.inner_index + budget).min(points.len());
                            let chunk = points[stream.inner_index..end].to_vec();
                            let cost = chunk.len();
                            stream.inner_index = end;
                            if stream.inner_index >= points.len() {
                                stream.index += 1;
                                stream.inner_started = false;
                                stream.inner_index = 0;
                            }
                            self.current_fp_def = Some(stream);
                            self.push_record(&WireRecord::FootprintDefOutlineSegmentPoints(chunk))?;
                            return Ok((cost, 0));
                        }
                        stream.index += 1;
                        stream.inner_started = false;
                        stream.inner_index = 0;
                        self.current_fp_def = Some(stream);
                        return Ok((1, 0));
                    }
                    stream.stage = 8;
                    stream.index = 0;
                    stream.pad_stream = None;
                }
                _ => {
                    if let Some(pad) = def.pads.get(stream.index) {
                        if let Some(ps) = stream.pad_stream.as_mut() {
                            match next_pad_stack_chunk(pad, ps, budget) {
                                PadChunk::Emit(chunk, cost) => {
                                    self.current_fp_def = Some(stream);
                                    self.push_record(&WireRecord::FootprintDefPadStack(chunk))?;
                                    return Ok((cost, 0));
                                }
                                PadChunk::Defer => {
                                    self.current_fp_def = Some(stream);
                                    return Ok((0, 0));
                                }
                                PadChunk::Done => {}
                            }
                            stream.pad_stream = None;
                            stream.index += 1;
                            self.current_fp_def = Some(stream);
                            return Ok((1, 0));
                        }
                        let weight = shape_weight(&pad.shape);
                        if weight > budget && budget < STEP_ITEMS {
                            self.current_fp_def = Some(stream);
                            return Ok((0, 0));
                        }
                        let (stripped, has_more) = strip_pad_stack(pad);
                        if has_more {
                            stream.pad_stream = Some(PadStream::default());
                        } else {
                            stream.index += 1;
                        }
                        self.current_fp_def = Some(stream);
                        self.push_record(&WireRecord::FootprintDefPad(Box::new(stripped)))?;
                        return Ok((weight.min(budget), 1));
                    }
                    return Ok((1, 0));
                }
            }
        }
    }

    fn encode_one(&mut self, budget: usize) -> Result<(usize, usize), String> {
        match self.phase {
            // Phase 0: project/board metadata and board setup layers/strata streamed within budget.
            0 => match self.subphase {
                0 => {
                    let ownership = match &self.project.board.ownership {
                        Ownership::Legacy => None,
                        Ownership::Explicit(registration) => Some(registration.clone()),
                    };
                    let baseline_meta = self.project.board.baseline.as_ref().map(|baseline| BaselineMeta {
                        format: baseline.format.clone(),
                        project: baseline.project,
                        board: baseline.board,
                        source: baseline.source.clone(),
                    });
                    let setup_meta = self.project.board.setup.as_ref().map(|setup| {
                        let stackup = setup.stackup();
                        WireSetupMeta {
                            stackup_id: stackup.id,
                            finished_thickness_nm: stackup.finished_thickness_nm,
                            finished_thickness_tolerance_nm: stackup.finished_thickness_tolerance_nm,
                            declared_minimum_thickness_nm: stackup.declared_minimum_thickness_nm,
                        }
                    });
                    let has_setup = setup_meta.is_some();
                    let record = WireRecord::Header(Box::new(WireHeader {
                        project_name: self.project.name.clone(),
                        project_id: self.project.id,
                        root_sheet_id: self.project.sheets.first().map_or_else(Uuid::nil, |sheet| sheet.sheet_id),
                        ownership,
                        setup_meta,
                        circuit_use: self.project.circuit_use,
                        baseline_meta,
                    }));
                    self.push_record(&record)?;
                    self.needs_intent = !self.project.board.local_nets.is_empty();
                    if has_setup {
                        self.subphase = 1;
                        self.sub_index = 0;
                    } else {
                        self.phase = 1;
                        self.index = 0;
                        self.subphase = 0;
                        self.sub_index = 0;
                    }
                    Ok((1, 0))
                }
                1 => {
                    let layers = self.project.board.setup.as_ref().map_or(&[][..], BoardSetup::layers);
                    let total = layers.len();
                    if self.sub_index < total {
                        let end = (self.sub_index + budget).min(total);
                        let chunk = layers[self.sub_index..end].to_vec();
                        let cost = chunk.len().max(1);
                        self.push_record(&WireRecord::SetupLayers(chunk))?;
                        if end >= total {
                            self.subphase = 2;
                            self.sub_index = 0;
                        } else {
                            self.sub_index = end;
                        }
                        Ok((cost, 0))
                    } else {
                        self.subphase = 2;
                        self.sub_index = 0;
                        Ok((1, 0))
                    }
                }
                _ => {
                    let strata = self.project.board.setup.as_ref().map_or(&[][..], |setup| setup.stackup().strata.as_slice());
                    let total = strata.len();
                    if self.sub_index < total {
                        let end = (self.sub_index + budget).min(total);
                        let chunk: Vec<WireStratum> = strata[self.sub_index..end]
                            .iter()
                            .map(|stratum| match stratum {
                                Stratum::Copper { layer, thickness_nm, thickness_tolerance_nm, thickness_basis, .. } => WireStratum::Copper {
                                    layer: *layer,
                                    thickness_nm: *thickness_nm,
                                    thickness_tolerance_nm: *thickness_tolerance_nm,
                                    thickness_basis: *thickness_basis,
                                },
                                Stratum::Dielectric { id, thickness_nm, thickness_tolerance_nm, .. } => {
                                    WireStratum::Dielectric { id: *id, thickness_nm: *thickness_nm, thickness_tolerance_nm: *thickness_tolerance_nm }
                                }
                            })
                            .collect();
                        let cost = chunk.len().max(1);
                        self.push_record(&WireRecord::SetupStrata(chunk))?;
                        if end >= total {
                            self.phase = 1;
                            self.index = 0;
                            self.subphase = 0;
                            self.sub_index = 0;
                        } else {
                            self.sub_index = end;
                        }
                        Ok((cost, 0))
                    } else {
                        self.phase = 1;
                        self.index = 0;
                        self.subphase = 0;
                        self.sub_index = 0;
                        Ok((1, 0))
                    }
                }
            },
            // Phase 1: saved impedance profiles, with layer rows streamed within the remaining budget.
            1 => {
                if let Some(profile) = self.project.board.impedance_profiles.get(self.index) {
                    if self.subphase == 0 {
                        let empty = profile.layers.is_empty();
                        let record = WireRecord::ProfileHeader { id: profile.id, name: profile.name.clone(), target: profile.target.clone() };
                        self.push_record(&record)?;
                        if empty {
                            self.index += 1;
                        } else {
                            self.subphase = 1;
                            self.sub_index = 0;
                        }
                        Ok((1, 0))
                    } else {
                        let total = profile.layers.len();
                        let end = (self.sub_index + budget).min(total);
                        let chunk = profile.layers[self.sub_index..end].to_vec();
                        let cost = chunk.len().max(1);
                        self.push_record(&WireRecord::ProfileLayers(chunk))?;
                        if end >= total {
                            self.index += 1;
                            self.subphase = 0;
                            self.sub_index = 0;
                        } else {
                            self.sub_index = end;
                        }
                        Ok((cost, 0))
                    }
                } else {
                    self.phase = 2;
                    self.index = 0;
                    self.subphase = 0;
                    self.sub_index = 0;
                    Ok((1, 0))
                }
            }
            // Phase 2: copper tracks.
            2 => {
                if let Some(track) = self.project.board.tracks.get(self.index) {
                    let record = WireRecord::Track(Box::new(track.clone()));
                    self.push_record(&record)?;
                    self.index += 1;
                } else {
                    self.phase = 3;
                    self.index = 0;
                    self.sub_index = 0;
                }
                Ok((1, 0))
            }
            // Phase 3: through vias, then board-local net rows; explicit via assignments and
            // local nets require schematic/registry input.
            3 => {
                if let Some(via) = self.project.board.vias.get(self.index) {
                    self.needs_intent |= via.net_assignment.is_some();
                    let record = WireRecord::Via(Box::new(via.clone()));
                    self.push_record(&record)?;
                    self.index += 1;
                } else if let Some(row) = self.project.board.local_nets.rows().get(self.sub_index) {
                    let record = WireRecord::LocalNet(Box::new(row.clone()));
                    self.push_record(&record)?;
                    self.sub_index += 1;
                } else {
                    self.sub_index = 0;
                    self.phase = 4;
                    self.index = 0;
                    self.subphase = 0;
                    self.key_cursor = None;
                    self.override_pad_stream = None;
                }
                Ok((1, 0))
            }
            // Phase 4: placed footprints, with mapping pad lists and pad-stack overrides streamed in chunks.
            4 => {
                let Some(footprint) = self.project.board.footprints().get(self.index) else {
                    self.phase = 5;
                    return Ok((1, 0));
                };
                match self.subphase {
                    0 => {
                        if let Some(key) = footprint.key() {
                            self.wanted_fp_defs.insert(key);
                        }
                        let record = WireRecord::FootprintHeader(Box::new(WireFootprintHeader {
                            id: footprint.id,
                            component: footprint.component,
                            board_reference: footprint.board_reference.clone(),
                            definition: footprint.definition.clone(),
                            definition_revision: footprint.definition_revision,
                            library: footprint.library.clone(),
                            has_mapping: footprint.mapping.is_some(),
                            pin_1_pad: footprint.pin_1_pad,
                            x_nm: footprint.x_nm,
                            y_nm: footprint.y_nm,
                            rotation: footprint.rotation,
                            bottom: footprint.bottom,
                            locked: footprint.locked,
                        }));
                        self.push_record(&record)?;
                        self.subphase = 1;
                        self.key_cursor = None;
                        self.sub_index = 0;
                        Ok((1, 0))
                    }
                    1 => {
                        if let Some((terminal, pads)) = footprint.mapping.as_ref().and_then(|map| next_str_entry(map, self.key_cursor.as_deref())) {
                            let slice = pads.pads();
                            let total = slice.len();
                            let start = self.sub_index;
                            let end = (start + budget).min(total);
                            let chunk = slice[start..end].to_vec();
                            let cost = chunk.len().max(1);
                            let terminal = terminal.clone();
                            let record = WireRecord::FootprintMappingChunk { terminal: terminal.clone(), pads: chunk };
                            self.push_record(&record)?;
                            if end >= total {
                                self.key_cursor = Some(terminal);
                                self.sub_index = 0;
                            } else {
                                self.sub_index = end;
                            }
                            Ok((cost, 0))
                        } else {
                            self.subphase = 2;
                            self.key_cursor = None;
                            self.sub_index = 0;
                            self.override_pad_stream = None;
                            Ok((1, 0))
                        }
                    }
                    _ => {
                        if let Some((pad_number, pad)) = next_str_entry(&footprint.pad_overrides, self.key_cursor.as_deref()) {
                            let pad_number = pad_number.clone();
                            if let Some(ps) = self.override_pad_stream.as_mut() {
                                match next_pad_stack_chunk(pad, ps, budget) {
                                    PadChunk::Emit(chunk, cost) => {
                                        self.push_record(&WireRecord::FootprintPadOverrideStack { pad_number, chunk })?;
                                        return Ok((cost, 0));
                                    }
                                    PadChunk::Defer => return Ok((0, 0)),
                                    PadChunk::Done => {}
                                }
                                self.override_pad_stream = None;
                                self.key_cursor = Some(pad_number);
                                return Ok((1, 0));
                            }
                            let weight = shape_weight(&pad.shape);
                            if weight > budget && budget < STEP_ITEMS {
                                return Ok((0, 0));
                            }
                            let (stripped, has_more) = strip_pad_stack(pad);
                            let record =
                                WireRecord::FootprintPadOverride(Box::new(WirePadOverride { pad_number: pad_number.clone(), pad: stripped }));
                            self.push_record(&record)?;
                            if has_more {
                                self.override_pad_stream = Some(PadStream::default());
                            } else {
                                self.key_cursor = Some(pad_number);
                            }
                            Ok((weight.min(budget), 1))
                        } else {
                            self.index += 1;
                            self.subphase = 0;
                            self.key_cursor = None;
                            self.override_pad_stream = None;
                            Ok((1, 0))
                        }
                    }
                }
            }
            // Phase 5: referenced footprint definitions streamed section-by-section and pad-by-pad.
            5 => {
                if self.current_fp_def.is_some() {
                    return self.encode_fp_def_step(budget);
                }
                if let Some(key) = self.wanted_fp_defs.pop_first() {
                    let Some(def) = self.project.board.definitions.get(&key) else {
                        return Ok((1, 0));
                    };
                    let record = WireRecord::FootprintDefHeader(Box::new(WireFootprintDefHeader {
                        format: def.format.clone(),
                        library: def.library.clone(),
                        id: def.id.clone(),
                        revision: def.revision,
                        name: def.name.clone(),
                        process: def.process,
                    }));
                    self.push_record(&record)?;
                    self.current_fp_def = Some(FpDefStream::new(key));
                    return Ok((1, 0));
                }
                self.phase = 6;
                self.index = 0;
                self.subphase = 0;
                self.sub_index = 0;
                self.id_cursor = None;
                Ok((1, 0))
            }
            // Phase 6: accepted baseline component references, then baseline nets streamed
            // name-chunk-by-chunk and terminal-by-terminal.
            6 => {
                let Some(baseline) = &self.project.board.baseline else {
                    self.phase = 7;
                    self.index = 0;
                    self.subphase = 0;
                    self.sub_index = 0;
                    return Ok((1, 0));
                };
                if self.subphase == 0 {
                    if let Some((&component, part)) = next_u64_entry(&baseline.components, self.id_cursor) {
                        let record = WireRecord::BaselineComponent { component, reference: part.reference.clone() };
                        self.push_record(&record)?;
                        self.id_cursor = Some(component);
                    } else {
                        self.id_cursor = None;
                        self.subphase = 1;
                        self.index = 0;
                        self.sub_index = 0;
                    }
                    return Ok((1, 0));
                }
                if let Some(net) = baseline.nets.get(self.index) {
                    if self.subphase == 1 {
                        let empty = net.names.is_empty();
                        let record = WireRecord::BaselineNetHeader { display_name: net.display_name.clone(), origin: net.origin };
                        self.push_record(&record)?;
                        self.subphase = if empty { 3 } else { 2 };
                        self.sub_index = 0;
                        Ok((1, 0))
                    } else if self.subphase == 2 {
                        let total = net.names.len();
                        let end = (self.sub_index + budget).min(total);
                        let chunk = net.names[self.sub_index..end].to_vec();
                        let cost = chunk.len().max(1);
                        self.push_record(&WireRecord::BaselineNetNames(chunk))?;
                        if end >= total {
                            self.subphase = 3;
                            self.sub_index = 0;
                        } else {
                            self.sub_index = end;
                        }
                        Ok((cost, 0))
                    } else if let Some(term) = net.terminals.get(self.sub_index) {
                        let record = WireRecord::BaselineNetTerminal { component: term.component, terminal: term.terminal.clone() };
                        self.push_record(&record)?;
                        self.sub_index += 1;
                        Ok((1, 0))
                    } else {
                        self.index += 1;
                        self.subphase = 1;
                        self.sub_index = 0;
                        Ok((1, 0))
                    }
                } else if self.needs_intent {
                    self.phase = 7;
                    self.index = 0;
                    self.subphase = 0;
                    self.sub_index = 0;
                    Ok((1, 0))
                } else {
                    self.done = true;
                    Ok((1, 0))
                }
            }
            // Phase 7: net registry records (streaming ambiguous branches and retired successors
            // within budget), then project parameters for `${...}` net-name resolution.
            7 => {
                if !(self.needs_intent || self.project.board.baseline.is_none()) {
                    self.phase = 8;
                    self.index = 0;
                    self.subphase = 0;
                    self.sub_index = 0;
                    self.id_cursor = None;
                    self.key_cursor = None;
                    return Ok((1, 0));
                }
                if self.subphase < 2
                    && let Some(rec) = self.project.net_registry.records.get(self.index)
                {
                    if self.subphase == 0 {
                        let (state, has_history) = match &rec.state {
                            crate::nets::State::Active {} => (WireNetState::Active, false),
                            crate::nets::State::Ambiguous { snapshot, branches } => {
                                (WireNetState::Ambiguous { snapshot: snapshot.clone() }, !branches.is_empty())
                            }
                            crate::nets::State::Retired { snapshot, reason, successors } => {
                                (WireNetState::Retired { snapshot: snapshot.clone(), reason: *reason }, !successors.is_empty())
                            }
                        };
                        let record = WireRecord::NetRecord(Box::new(WireNetRecord {
                            id: rec.id,
                            generated_number: rec.generated_number,
                            primary: rec.primary.clone(),
                            fallbacks: rec.fallbacks.clone(),
                            state,
                        }));
                        self.push_record(&record)?;
                        if has_history {
                            self.subphase = 1;
                            self.sub_index = 0;
                        } else {
                            self.index += 1;
                        }
                        Ok((1, 0))
                    } else {
                        let ids: &[Uuid] = match &rec.state {
                            crate::nets::State::Ambiguous { branches, .. } => branches,
                            crate::nets::State::Retired { successors, .. } => successors,
                            crate::nets::State::Active {} => &[],
                        };
                        let total = ids.len();
                        let end = (self.sub_index + budget).min(total);
                        let chunk = ids[self.sub_index..end].to_vec();
                        let cost = chunk.len().max(1);
                        if !chunk.is_empty() {
                            self.push_record(&WireRecord::NetRecordHistory(chunk))?;
                        }
                        if end >= total {
                            self.index += 1;
                            self.subphase = 0;
                            self.sub_index = 0;
                        } else {
                            self.sub_index = end;
                        }
                        Ok((cost, 0))
                    }
                } else {
                    if self.subphase < 2 {
                        self.subphase = 2;
                        self.key_cursor = None;
                    }
                    if let Some((name, value)) = next_str_entry(&self.project.parameters, self.key_cursor.as_deref()) {
                        let name = name.clone();
                        let record = WireRecord::ProjectParameter { name: name.clone(), value: value.clone() };
                        self.push_record(&record)?;
                        self.key_cursor = Some(name);
                    } else {
                        self.phase = 8;
                        self.index = 0;
                        self.subphase = 0;
                        self.sub_index = 0;
                        self.id_cursor = None;
                        self.key_cursor = None;
                    }
                    Ok((1, 0))
                }
            }
            // Phase 8: schematic components and custom fields (only for unbaselined boards or
            // explicit via assignments).
            8 => {
                if self.subphase == 1 {
                    if let Some(part) = self.id_cursor.and_then(|id| self.project.components.get(&id))
                        && let Some((id, field)) = next_str_entry(&part.metadata.fields, self.key_cursor.as_deref())
                    {
                        let id = id.clone();
                        let record = WireRecord::ComponentField { id: id.clone(), name: field.name.clone(), value: field.value.clone() };
                        self.push_record(&record)?;
                        self.key_cursor = Some(id);
                    } else {
                        self.subphase = 0;
                        self.key_cursor = None;
                    }
                    return Ok((1, 0));
                }
                if let Some((&ordinal, part)) = next_u64_entry(&self.project.components, self.id_cursor) {
                    let key = (part.definition.library.clone(), part.definition.id.clone(), part.definition.revision());
                    self.wanted_sym_defs.entry(key).or_insert_with(|| part.definition.clone());
                    let value = if part.definition.power_terminal().is_some() { part.value.clone() } else { part.display_value().into_owned() };
                    let has_fields = !part.metadata.fields.is_empty();
                    let record = WireRecord::Component(Box::new(WireComponent {
                        ordinal,
                        library: part.definition.library.clone(),
                        def_id: part.definition.id.clone(),
                        revision: part.definition.revision(),
                        reference_number: part.reference_number,
                        reference: part.reference.clone(),
                        value,
                    }));
                    self.push_record(&record)?;
                    self.id_cursor = Some(ordinal);
                    if has_fields {
                        self.subphase = 1;
                        self.key_cursor = None;
                    }
                } else {
                    self.phase = 9;
                    self.subphase = 0;
                    self.key_cursor = None;
                }
                Ok((1, 0))
            }
            // Phase 9: referenced symbol definitions streamed pin-by-pin without drawing strokes.
            9 => {
                if let Some(stream) = self.current_sym_def.as_mut() {
                    let next_record = if let Some(pin) = stream.def.pins.get(stream.pin_index) {
                        stream.pin_index += 1;
                        Some(WireRecord::SymDefPin(Box::new(WirePin::from(pin))))
                    } else if let Some(unit) = stream.def.units.get(stream.unit_index) {
                        if !stream.unit_header_sent {
                            stream.unit_header_sent = true;
                            Some(WireRecord::SymDefUnitHeader { unit: unit.unit.clone() })
                        } else if let Some(pin) = unit.pins.get(stream.unit_pin_index) {
                            stream.unit_pin_index += 1;
                            Some(WireRecord::SymDefUnitPin(Box::new(WirePin::from(pin))))
                        } else {
                            stream.unit_index += 1;
                            stream.unit_pin_index = 0;
                            stream.unit_header_sent = false;
                            None
                        }
                    } else {
                        self.current_sym_def = None;
                        None
                    };
                    if let Some(record) = next_record {
                        self.push_record(&record)?;
                    }
                    return Ok((1, 0));
                }
                if let Some((_key, def)) = self.wanted_sym_defs.pop_first() {
                    let record = WireRecord::SymDefHeader(Box::new(WireSymDefHeader {
                        library: def.library.clone(),
                        id: def.id.clone(),
                        name: def.name.clone(),
                        revision: def.revision,
                        format_version: def.format_version,
                        behavior: def.behavior.clone(),
                        reference_prefix: def.reference_prefix.clone(),
                        value: def.value.clone(),
                    }));
                    self.push_record(&record)?;
                    self.current_sym_def = Some(SymDefStream { def, pin_index: 0, unit_index: 0, unit_pin_index: 0, unit_header_sent: false });
                    return Ok((1, 0));
                }
                self.phase = 10;
                self.index = 0;
                self.subphase = 0;
                self.sub_index = 0;
                self.id_cursor = None;
                self.wire_bend_cursor = None;
                Ok((1, 0))
            }
            // Phase 10: schematic sheet connectivity elements.
            _ => {
                let Some(sheet) = self.project.sheets.get(self.index) else {
                    self.done = true;
                    return Ok((1, 0));
                };
                match self.subphase {
                    0 => {
                        let record = WireRecord::SheetHeader {
                            sheet_id: sheet.sheet_id,
                            sheet_name: sheet.sheet_name.clone(),
                            occurrence_id: sheet.occurrence_id,
                        };
                        self.push_record(&record)?;
                        self.subphase = 1;
                        self.sub_index = 0;
                        Ok((1, 0))
                    }
                    1 => {
                        if let Some(symbol) = sheet.symbols.get(self.sub_index) {
                            let record = WireRecord::SheetSymbol(Box::new(PendingSymbol {
                                ordinal: symbol.ordinal,
                                component: symbol.component,
                                unit: symbol.unit.clone(),
                                unit_index: symbol.unit_index,
                                position: symbol.position,
                                rotation: symbol.rotation,
                                mirrored: symbol.mirrored,
                            }));
                            self.push_record(&record)?;
                            self.sub_index += 1;
                        } else {
                            self.subphase = 2;
                            self.sub_index = 0;
                            self.wire_bend_cursor = None;
                        }
                        Ok((1, 0))
                    }
                    2 => {
                        if let Some(wire) = sheet.wires.get(self.sub_index) {
                            if let Some(start) = self.wire_bend_cursor {
                                let bends = wire.bends.as_deref().unwrap_or(&[]);
                                let total = bends.len();
                                let end = (start + budget).min(total);
                                let chunk = bends[start..end].to_vec();
                                let cost = chunk.len().max(1);
                                self.push_record(&WireRecord::SheetWireBends(chunk))?;
                                if end >= total {
                                    self.wire_bend_cursor = None;
                                    self.sub_index += 1;
                                } else {
                                    self.wire_bend_cursor = Some(end);
                                }
                                Ok((cost, 0))
                            } else {
                                let has_bends = wire.bends.is_some();
                                let non_empty_bends = wire.bends.as_ref().is_some_and(|b| !b.is_empty());
                                let record = WireRecord::SheetWireHeader(Box::new(WireSheetWireHeader {
                                    ordinal: wire.ordinal,
                                    endpoints: [WireEnd::from(wire.endpoints[0]), WireEnd::from(wire.endpoints[1])],
                                    has_bends,
                                }));
                                self.push_record(&record)?;
                                if non_empty_bends {
                                    self.wire_bend_cursor = Some(0);
                                } else {
                                    self.sub_index += 1;
                                }
                                Ok((1, 0))
                            }
                        } else {
                            self.wire_bend_cursor = None;
                            self.subphase = 3;
                            self.id_cursor = None;
                            Ok((1, 0))
                        }
                    }
                    3 => {
                        if let Some((&id, &at)) = next_u64_entry(&sheet.junctions, self.id_cursor) {
                            let record = WireRecord::SheetJunction { id, at };
                            self.push_record(&record)?;
                            self.id_cursor = Some(id);
                        } else {
                            self.subphase = 4;
                            self.sub_index = 0;
                        }
                        Ok((1, 0))
                    }
                    4 => {
                        if let Some(label) = sheet.labels.get(self.sub_index) {
                            let record = WireRecord::SheetLabel(Box::new(crate::hierarchy::Label {
                                id: label.id,
                                name: label.name.clone(),
                                direction: label.direction,
                                at: label.at,
                                orientation: label.orientation,
                                imported_aliases: Vec::new(),
                                slot: label.slot,
                                parent_pin: label.parent_pin,
                            }));
                            self.push_record(&record)?;
                            self.sub_index += 1;
                        } else {
                            self.subphase = 5;
                            self.sub_index = 0;
                        }
                        Ok((1, 0))
                    }
                    5 => {
                        if let Some(label) = sheet.net_labels.get(self.sub_index) {
                            let record = WireRecord::SheetNetLabel(Box::new(label.clone()));
                            self.push_record(&record)?;
                            self.sub_index += 1;
                        } else {
                            self.subphase = 6;
                            self.sub_index = 0;
                        }
                        Ok((1, 0))
                    }
                    6 => {
                        if let Some(subsheet) = sheet.subsheets.get(self.sub_index) {
                            let record = WireRecord::SheetSubsheet(Box::new(subsheet.clone()));
                            self.push_record(&record)?;
                            self.sub_index += 1;
                        } else {
                            self.subphase = 7;
                            self.sub_index = 0;
                            self.key_cursor = None;
                        }
                        Ok((1, 0))
                    }
                    _ => {
                        if let Some((name, value)) = next_str_entry(&sheet.parameters, self.key_cursor.as_deref()) {
                            let name = name.clone();
                            let record = WireRecord::SheetParameter { name: name.clone(), value: value.clone() };
                            self.push_record(&record)?;
                            self.key_cursor = Some(name);
                        } else {
                            self.index += 1;
                            self.subphase = 0;
                            self.sub_index = 0;
                            self.key_cursor = None;
                        }
                        Ok((1, 0))
                    }
                }
            }
        }
    }
}

fn shape_weight(shape: &definition::PadShape) -> usize {
    match shape {
        definition::PadShape::Polygon { points, .. } => points.len().max(1),
        definition::PadShape::Compound { geometry, .. } => geometry
            .primitives
            .iter()
            .map(|primitive| match primitive {
                crate::board::compound_pad::Primitive::Polygon { points, .. } => points.len().max(1),
                _ => 1,
            })
            .sum::<usize>()
            .max(1),
        _ => 1,
    }
}

fn feature_weight(feature: &LayerFeature) -> usize {
    match feature {
        LayerFeature::Omitted => 1,
        LayerFeature::Shape { land } => shape_weight(&land.geometry.shape),
    }
}

/// Build just the base land: cloning a pad and clearing its lists would still walk the entire stack.
fn strip_pad_stack(pad: &RectPad) -> (RectPad, bool) {
    let stripped = RectPad {
        number: pad.number.clone(),
        center: pad.center,
        width_nm: pad.width_nm,
        height_nm: pad.height_nm,
        rotation: pad.rotation,
        shape: pad.shape.clone(),
        copper: pad.copper,
        corner_radius_nm: pad.corner_radius_nm,
        drill_nm: pad.drill_nm,
        plated_slot: pad.plated_slot,
        machining: pad.machining.clone(),
        opposite_copper: None,
        pad_stack: pad.pad_stack.as_ref().map(|_| Box::<PadStack>::default()),
        process: pad.process,
        finished_hole: pad.finished_hole,
        castellated: pad.castellated,
    };
    (stripped, pad.opposite_copper.is_some() || pad.pad_stack.is_some())
}

enum PadChunk {
    Emit(WirePadStackChunk, usize),
    Defer,
    Done,
}

fn next_pad_stack_chunk(pad: &RectPad, stream: &mut PadStream, budget: usize) -> PadChunk {
    use WirePadStackChunk as Chunk;
    let stack = pad.pad_stack.as_deref();
    loop {
        let item = match stream.stage {
            0 => pad.opposite_copper.clone().map(Chunk::OppositeCopper),
            1 => stack.and_then(|s| s.mounting_mask.clone()).map(|f| Chunk::MountingMask(Box::new(f))),
            2 => stack.and_then(|s| s.opposite_mask.clone()).map(|f| Chunk::OppositeMask(Box::new(f))),
            3 => stack.and_then(|s| s.mounting_paste.clone()).map(|f| Chunk::MountingPaste(Box::new(f))),
            4 => stack.and_then(|s| s.opposite_paste.clone()).map(|f| Chunk::OppositePaste(Box::new(f))),
            5 => stack.and_then(|s| s.copper.get(stream.offset)).map(|c| Chunk::Copper(Box::new(c.clone()))),
            6 => stack.and_then(|s| s.mounting_paste_openings.get(stream.offset)).map(|l| Chunk::MountingPasteOpening(Box::new(l.clone()))),
            7 => stack.and_then(|s| s.opposite_paste_openings.get(stream.offset)).map(|l| Chunk::OppositePasteOpening(Box::new(l.clone()))),
            _ => return PadChunk::Done,
        };
        let Some(item) = item else {
            stream.stage += 1;
            stream.offset = 0;
            continue;
        };
        let weight = match &item {
            Chunk::OppositeCopper(land) => shape_weight(&land.shape),
            Chunk::MountingMask(f) | Chunk::OppositeMask(f) | Chunk::MountingPaste(f) | Chunk::OppositePaste(f) => feature_weight(f),
            Chunk::Copper(c) => feature_weight(&c.feature),
            Chunk::MountingPasteOpening(l) | Chunk::OppositePasteOpening(l) => shape_weight(&l.geometry.shape),
        };
        if weight > budget && budget < STEP_ITEMS {
            return PadChunk::Defer;
        }
        if stream.stage < 5 {
            stream.stage += 1;
        } else {
            stream.offset += 1;
        }
        return PadChunk::Emit(item, weight.min(budget));
    }
}

fn apply_pad_stack_chunk(pad: &mut RectPad, chunk: WirePadStackChunk) -> Result<(), String> {
    let stack = pad.pad_stack.as_deref_mut().ok_or("pad stack chunk without pad stack");
    match chunk {
        WirePadStackChunk::OppositeCopper(land) => pad.opposite_copper = Some(land),
        WirePadStackChunk::MountingMask(f) => stack?.mounting_mask = Some(*f),
        WirePadStackChunk::OppositeMask(f) => stack?.opposite_mask = Some(*f),
        WirePadStackChunk::MountingPaste(f) => stack?.mounting_paste = Some(*f),
        WirePadStackChunk::OppositePaste(f) => stack?.opposite_paste = Some(*f),
        WirePadStackChunk::Copper(item) => stack?.copper.push(*item),
        WirePadStackChunk::MountingPasteOpening(item) => stack?.mounting_paste_openings.push(*item),
        WirePadStackChunk::OppositePasteOpening(item) => stack?.opposite_paste_openings.push(*item),
    }
    Ok(())
}

fn next_str_entry<'a, V>(map: &'a BTreeMap<String, V>, cursor: Option<&str>) -> Option<(&'a String, &'a V)> {
    match cursor {
        None => map.iter().next(),
        Some(prev) => map.range::<str, _>((Bound::Excluded(prev), Bound::Unbounded)).next(),
    }
}

fn next_u64_entry<V>(map: &BTreeMap<u64, V>, cursor: Option<u64>) -> Option<(&u64, &V)> {
    match cursor {
        None => map.iter().next(),
        Some(prev) => map.range((Bound::Excluded(prev), Bound::Unbounded)).next(),
    }
}

#[derive(Serialize, Deserialize)]
struct BaselineMeta {
    format: String,
    project: Uuid,
    board: Uuid,
    source: SourceCapture,
}

#[derive(Serialize, Deserialize)]
struct WireSetupMeta {
    stackup_id: Uuid,
    finished_thickness_nm: Option<i64>,
    finished_thickness_tolerance_nm: Option<i64>,
    declared_minimum_thickness_nm: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct WireHeader {
    project_name: String,
    project_id: Uuid,
    root_sheet_id: Uuid,
    ownership: Option<Option<Registration>>,
    setup_meta: Option<WireSetupMeta>,
    circuit_use: Option<Uuid>,
    baseline_meta: Option<BaselineMeta>,
}

#[derive(Serialize, Deserialize)]
enum WireStratum {
    Copper { layer: Uuid, thickness_nm: Option<i64>, thickness_tolerance_nm: Option<i64>, thickness_basis: Option<ThicknessBasis> },
    Dielectric { id: Uuid, thickness_nm: Option<i64>, thickness_tolerance_nm: Option<i64> },
}

#[derive(Serialize, Deserialize)]
struct WireFootprintHeader {
    id: u64,
    component: u64,
    board_reference: Option<String>,
    definition: String,
    definition_revision: u32,
    library: Option<String>,
    has_mapping: bool,
    pin_1_pad: u8,
    x_nm: i64,
    y_nm: i64,
    rotation: u16,
    bottom: bool,
    locked: bool,
}

#[derive(Serialize, Deserialize)]
struct WirePadOverride {
    pad_number: String,
    pad: RectPad,
}

#[derive(Serialize, Deserialize)]
enum WirePadStackChunk {
    OppositeCopper(Box<LandGeometry>),
    MountingMask(Box<LayerFeature>),
    OppositeMask(Box<LayerFeature>),
    MountingPaste(Box<LayerFeature>),
    OppositePaste(Box<LayerFeature>),
    Copper(Box<CopperOverride>),
    MountingPasteOpening(Box<OffsetLand>),
    OppositePasteOpening(Box<OffsetLand>),
}

#[derive(Serialize, Deserialize)]
struct WireFootprintDefHeader {
    format: String,
    library: String,
    id: String,
    revision: u32,
    name: String,
    process: Option<crate::board::pad_process::Process>,
}

#[derive(Serialize, Deserialize)]
enum WireNetState {
    Active,
    Ambiguous { snapshot: SourceCapture },
    Retired { snapshot: SourceCapture, reason: crate::nets::Retirement },
}

#[derive(Serialize, Deserialize)]
struct WireNetRecord {
    id: Uuid,
    generated_number: Option<u32>,
    primary: crate::nets::Anchor,
    fallbacks: Vec<crate::nets::Anchor>,
    state: WireNetState,
}

#[derive(Serialize, Deserialize)]
struct WireComponent {
    ordinal: u64,
    library: String,
    def_id: String,
    revision: u32,
    reference_number: usize,
    reference: String,
    value: String,
}

#[derive(Serialize, Deserialize)]
struct WireSymDefHeader {
    library: String,
    id: String,
    name: String,
    revision: u32,
    format_version: u8,
    behavior: Option<crate::library::Behavior>,
    reference_prefix: String,
    value: String,
}

#[derive(Serialize, Deserialize)]
struct WirePin {
    number: String,
    offset: Point,
    name: Option<String>,
    electrical_type: ElectricalType,
}

impl From<&PinDefinition> for WirePin {
    fn from(pin: &PinDefinition) -> Self {
        Self { number: pin.number.clone(), offset: pin.offset, name: pin.name.clone(), electrical_type: pin.electrical_type }
    }
}

impl From<WirePin> for PinDefinition {
    fn from(pin: WirePin) -> Self {
        Self {
            number: pin.number,
            offset: pin.offset,
            name: pin.name,
            electrical_type: pin.electrical_type,
            alternates: Vec::new(),
            appearance: None,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum WireEnd {
    Terminal { symbol: u64, pin: String },
    Junction(u64),
    Label(u64),
    NetLabel(u64),
    SheetPin(u64),
}

impl From<WireEndpoint> for WireEnd {
    fn from(endpoint: WireEndpoint) -> Self {
        match endpoint {
            WireEndpoint::Terminal(terminal) => Self::Terminal { symbol: terminal.symbol, pin: terminal.number().to_owned() },
            WireEndpoint::Junction(id) => Self::Junction(id),
            WireEndpoint::Label(id) => Self::Label(id),
            WireEndpoint::NetLabel(id) => Self::NetLabel(id),
            WireEndpoint::SheetPin(id) => Self::SheetPin(id),
        }
    }
}

impl WireEnd {
    fn into_endpoint(self) -> Result<WireEndpoint, String> {
        Ok(match self {
            Self::Terminal { symbol, pin } => {
                let value = json!({"symbol": format!("symbol-{symbol}"), "terminal": pin});
                let terminal = Terminal::parse(&value).ok_or_else(|| "invalid wire terminal in width-check stream".to_owned())?;
                WireEndpoint::Terminal(terminal)
            }
            Self::Junction(id) => WireEndpoint::Junction(id),
            Self::Label(id) => WireEndpoint::Label(id),
            Self::NetLabel(id) => WireEndpoint::NetLabel(id),
            Self::SheetPin(id) => WireEndpoint::SheetPin(id),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct PendingSymbol {
    ordinal: u64,
    component: u64,
    unit: String,
    unit_index: usize,
    position: Point,
    rotation: u8,
    mirrored: bool,
}

#[derive(Serialize, Deserialize)]
struct WireSheetWireHeader {
    ordinal: u64,
    endpoints: [WireEnd; 2],
    has_bends: bool,
}

#[derive(Serialize, Deserialize)]
enum WireRecord {
    Header(Box<WireHeader>),
    SetupLayers(Vec<SetupLayer>),
    SetupStrata(Vec<WireStratum>),
    ProfileHeader { id: Uuid, name: String, target: ProfileTarget },
    ProfileLayers(Vec<ProfileLayer>),
    Track(Box<Track>),
    Via(Box<Via>),
    LocalNet(Box<LocalNetRow>),
    FootprintHeader(Box<WireFootprintHeader>),
    FootprintMappingChunk { terminal: String, pads: Vec<String> },
    FootprintPadOverride(Box<WirePadOverride>),
    FootprintPadOverrideStack { pad_number: String, chunk: WirePadStackChunk },
    FootprintDefHeader(Box<WireFootprintDefHeader>),
    FootprintDefNonPlatedHoles(Vec<definition::CircularNpth>),
    FootprintDefMechanicalSlots(Vec<crate::board::slot::MechanicalSlot>),
    FootprintDefUserLayers(Vec<crate::board::user_artwork::Layer>),
    FootprintDefLayerArtwork(Vec<crate::board::user_artwork::Artwork>),
    FootprintDefNetTieHeader { id: String },
    FootprintDefNetTiePads(Vec<String>),
    FootprintDefJumperGroupHeader { id: String },
    FootprintDefJumperGroupPads(Vec<String>),
    FootprintDefOutlineCutoutHeader,
    FootprintDefOutlineCutoutPoints(Vec<Point>),
    FootprintDefOutlineSegmentHeader,
    FootprintDefOutlineSegmentPoints(Vec<Point>),
    FootprintDefPad(Box<RectPad>),
    FootprintDefPadStack(WirePadStackChunk),
    BaselineComponent { component: u64, reference: String },
    BaselineNetHeader { display_name: Option<String>, origin: Option<NetOrigin> },
    BaselineNetNames(Vec<String>),
    BaselineNetTerminal { component: u64, terminal: String },
    NetRecord(Box<WireNetRecord>),
    NetRecordHistory(Vec<Uuid>),
    ProjectParameter { name: String, value: String },
    Component(Box<WireComponent>),
    ComponentField { id: String, name: String, value: String },
    SymDefHeader(Box<WireSymDefHeader>),
    SymDefPin(Box<WirePin>),
    SymDefUnitHeader { unit: String },
    SymDefUnitPin(Box<WirePin>),
    SheetHeader { sheet_id: Uuid, sheet_name: String, occurrence_id: Option<Uuid> },
    SheetSymbol(Box<PendingSymbol>),
    SheetWireHeader(Box<WireSheetWireHeader>),
    SheetWireBends(Vec<Point>),
    SheetJunction { id: u64, at: Point },
    SheetParameter { name: String, value: String },
    SheetLabel(Box<crate::hierarchy::Label>),
    SheetNetLabel(Box<crate::net_labels::Label>),
    SheetSubsheet(Box<crate::hierarchy::SheetSymbol>),
}

struct PendingComponent {
    part: WireComponent,
    fields: BTreeMap<String, crate::schematic::fields::Field>,
}

struct PendingSheet {
    sheet_id: Uuid,
    sheet_name: String,
    occurrence_id: Option<Uuid>,
    symbols: Vec<PendingSymbol>,
    parameters: crate::parameters::Parameters,
    wires: Vec<Wire>,
    junctions: BTreeMap<u64, Point>,
    labels: Vec<crate::hierarchy::Label>,
    net_labels: Vec<crate::net_labels::Label>,
    subsheets: Vec<crate::hierarchy::SheetSymbol>,
}

fn decode_stream(stream: &str) -> Result<Project, String> {
    let mut header: Option<WireHeader> = None;
    let mut setup_layers: Vec<SetupLayer> = Vec::new();
    let mut setup_strata: Vec<Stratum> = Vec::new();
    let mut baseline: Option<Baseline> = None;
    let mut profiles = Vec::new();
    let mut tracks = Vec::new();
    let mut vias = Vec::new();
    let mut local_rows: Vec<LocalNetRow> = Vec::new();
    let mut footprints: Vec<Footprint> = Vec::new();
    let mut by_component = BTreeMap::new();
    let mut fp_defs: Vec<(definition::Key, FootprintDefinition)> = Vec::new();
    let mut net_records = Vec::new();
    let mut project_parameters = crate::parameters::Parameters::new();
    let mut raw_components: Vec<PendingComponent> = Vec::new();
    let mut raw_sym_defs: Vec<(SymDefKey, SymbolDefinition)> = Vec::new();
    let mut raw_sheets: Vec<PendingSheet> = Vec::new();

    for line in stream.lines() {
        if line.is_empty() {
            continue;
        }
        let record: WireRecord = serde_json::from_str(line).map_err(|e| e.to_string())?;
        match record {
            WireRecord::Header(mut h) => {
                if header.is_some() {
                    return Err("duplicate width-check stream header".into());
                }
                if let Some(meta) = h.baseline_meta.take() {
                    baseline = Some(Baseline {
                        format: meta.format,
                        project: meta.project,
                        board: meta.board,
                        source: meta.source,
                        components: BTreeMap::new(),
                        nets: Vec::new(),
                    });
                }
                header = Some(*h);
            }
            WireRecord::SetupLayers(layers) => setup_layers.extend(layers),
            WireRecord::SetupStrata(strata) => {
                setup_strata.extend(strata.into_iter().map(|stratum| match stratum {
                    WireStratum::Copper { layer, thickness_nm, thickness_tolerance_nm, thickness_basis } => {
                        Stratum::Copper { layer, thickness_nm, role: None, base_copper: None, thickness_tolerance_nm, thickness_basis }
                    }
                    WireStratum::Dielectric { id, thickness_nm, thickness_tolerance_nm } => {
                        Stratum::Dielectric { id, material: None, construction: None, thickness_tolerance_nm, thickness_nm }
                    }
                }));
            }
            WireRecord::ProfileHeader { id, name, target } => profiles.push(Profile { id, name, target, layers: Vec::new() }),
            WireRecord::ProfileLayers(layers) => {
                let profile = profiles.last_mut().ok_or("profile layers without profile header")?;
                profile.layers.extend(layers);
            }
            WireRecord::Track(track) => tracks.push(*track),
            WireRecord::Via(via) => vias.push(*via),
            WireRecord::LocalNet(row) => local_rows.push(*row),
            WireRecord::FootprintHeader(h) => {
                let h = *h;
                let index = footprints.len();
                if h.component != 0 {
                    by_component.insert(h.component, index);
                }
                footprints.push(Footprint {
                    id: h.id,
                    component: h.component,
                    board_reference: h.board_reference,
                    definition: h.definition,
                    definition_revision: h.definition_revision,
                    library: h.library,
                    mapping: h.has_mapping.then(BTreeMap::new),
                    unconnected_pads: Vec::new(),
                    pin_1_pad: h.pin_1_pad,
                    x_nm: h.x_nm,
                    y_nm: h.y_nm,
                    rotation: h.rotation,
                    bottom: h.bottom,
                    locked: h.locked,
                    reference_offset: None,
                    reference_text: None,
                    test_points: BTreeMap::new(),
                    pad_overrides: BTreeMap::new(),
                });
            }
            WireRecord::FootprintMappingChunk { terminal, pads } => {
                let footprint = footprints.last_mut().ok_or("footprint mapping without footprint header")?;
                let map = footprint.mapping.get_or_insert_with(BTreeMap::new);
                match map.get_mut(&terminal) {
                    None => {
                        map.insert(terminal, PadIds::from(pads));
                    }
                    Some(existing) => {
                        let mut combined = existing.pads().to_vec();
                        combined.extend(pads);
                        *existing = PadIds::from(combined);
                    }
                }
            }
            WireRecord::FootprintPadOverride(entry) => {
                let entry = *entry;
                let footprint = footprints.last_mut().ok_or("pad override without footprint header")?;
                footprint.pad_overrides.insert(entry.pad_number, entry.pad);
            }
            WireRecord::FootprintPadOverrideStack { pad_number, chunk } => {
                let footprint = footprints.last_mut().ok_or("pad override stack without footprint header")?;
                let pad = footprint.pad_overrides.get_mut(&pad_number).ok_or("pad override stack without pad override")?;
                apply_pad_stack_chunk(pad, chunk)?;
            }
            WireRecord::FootprintDefHeader(h) => {
                let h = *h;
                let key = (h.library.clone(), h.id.clone(), h.revision);
                fp_defs.push((
                    key,
                    FootprintDefinition {
                        format: h.format,
                        library: h.library,
                        id: h.id,
                        revision: h.revision,
                        name: h.name,
                        license: String::new(),
                        source: definition::Source { kind: String::new(), reference: String::new(), locator: String::new() },
                        pads: Vec::new(),
                        non_plated_holes: Vec::new(),
                        mechanical_slots: Vec::new(),
                        user_layers: Vec::new(),
                        layer_artwork: Vec::new(),
                        fields: Vec::new(),
                        process: h.process,
                        net_ties: Vec::new(),
                        jumper_groups: Vec::new(),
                        rule_areas: Vec::new(),
                        assets: Vec::new(),
                        imported_body_models: Vec::new(),
                        reference_images: Vec::new(),
                        outline_cutouts: Vec::new(),
                        outline_segments: Vec::new(),
                        graphics: Vec::new(),
                        artwork: Vec::new(),
                        silkscreen: Vec::new(),
                        reference: None,
                        reference_offset: None,
                        assembly_label: None,
                        orientation: None,
                        courtyard_required: false,
                    },
                ));
            }
            WireRecord::FootprintDefNonPlatedHoles(items) => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint holes without definition header")?;
                def.non_plated_holes.extend(items);
            }
            WireRecord::FootprintDefMechanicalSlots(items) => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint slots without definition header")?;
                def.mechanical_slots.extend(items);
            }
            WireRecord::FootprintDefUserLayers(items) => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint user layers without definition header")?;
                def.user_layers.extend(items);
            }
            WireRecord::FootprintDefLayerArtwork(items) => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint artwork without definition header")?;
                def.layer_artwork.extend(items);
            }
            WireRecord::FootprintDefNetTieHeader { id } => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint net tie without definition header")?;
                def.net_ties.push(crate::board::pad_groups::Group { id, pads: Vec::new() });
            }
            WireRecord::FootprintDefNetTiePads(pads) => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint net tie pads without definition header")?;
                let group = def.net_ties.last_mut().ok_or("footprint net tie pads without net tie header")?;
                group.pads.extend(pads);
            }
            WireRecord::FootprintDefJumperGroupHeader { id } => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint jumper group without definition header")?;
                def.jumper_groups.push(crate::board::pad_groups::Group { id, pads: Vec::new() });
            }
            WireRecord::FootprintDefJumperGroupPads(pads) => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint jumper group pads without definition header")?;
                let group = def.jumper_groups.last_mut().ok_or("footprint jumper group pads without jumper header")?;
                group.pads.extend(pads);
            }
            WireRecord::FootprintDefOutlineCutoutHeader => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint outline cutout without definition header")?;
                def.outline_cutouts.push(Vec::new());
            }
            WireRecord::FootprintDefOutlineCutoutPoints(points) => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint outline cutout points without definition header")?;
                let outline = def.outline_cutouts.last_mut().ok_or("footprint outline cutout points without cutout header")?;
                outline.extend(points);
            }
            WireRecord::FootprintDefOutlineSegmentHeader => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint outline segment without definition header")?;
                def.outline_segments.push(Vec::new());
            }
            WireRecord::FootprintDefOutlineSegmentPoints(points) => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint outline segment points without definition header")?;
                let outline = def.outline_segments.last_mut().ok_or("footprint outline segment points without segment header")?;
                outline.extend(points);
            }
            WireRecord::FootprintDefPad(pad) => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint pad without definition header")?;
                def.pads.push(*pad);
            }
            WireRecord::FootprintDefPadStack(chunk) => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint pad stack without definition header")?;
                let pad = def.pads.last_mut().ok_or("footprint pad stack without pad")?;
                apply_pad_stack_chunk(pad, chunk)?;
            }
            WireRecord::BaselineComponent { component, reference } => {
                let base = baseline.as_mut().ok_or("baseline component without baseline header")?;
                base.components.insert(
                    component,
                    PartInstanceState {
                        library: String::new(),
                        definition: String::new(),
                        revision: 0,
                        reference,
                        value: String::new(),
                        primary_quantity: None,
                        terminals: Vec::new(),
                        package: None,
                    },
                );
            }
            WireRecord::BaselineNetHeader { display_name, origin } => {
                let base = baseline.as_mut().ok_or("baseline net without baseline header")?;
                base.nets.push(NetState { display_name, terminals: Vec::new(), names: Vec::new(), origin });
            }
            WireRecord::BaselineNetNames(names) => {
                let base = baseline.as_mut().ok_or("baseline net names without baseline header")?;
                let net = base.nets.last_mut().ok_or("baseline net names without net header")?;
                net.names.extend(names);
            }
            WireRecord::BaselineNetTerminal { component, terminal } => {
                let base = baseline.as_mut().ok_or("baseline terminal without baseline header")?;
                let net = base.nets.last_mut().ok_or("baseline terminal without net header")?;
                net.terminals.push(TerminalKey { component, terminal });
            }
            WireRecord::NetRecord(rec) => {
                let rec = *rec;
                let state = match rec.state {
                    WireNetState::Active => crate::nets::State::Active {},
                    WireNetState::Ambiguous { snapshot } => crate::nets::State::Ambiguous { snapshot, branches: Vec::new() },
                    WireNetState::Retired { snapshot, reason } => crate::nets::State::Retired { snapshot, reason, successors: Vec::new() },
                };
                net_records.push(crate::nets::Record {
                    id: rec.id,
                    generated_number: rec.generated_number,
                    primary: rec.primary,
                    fallbacks: rec.fallbacks,
                    lineage: Vec::new(),
                    state,
                    class_bindings: Vec::new(),
                    authored_intent: Default::default(),
                    appearance: None,
                });
            }
            WireRecord::NetRecordHistory(ids) => {
                let rec = net_records.last_mut().ok_or("net record history without net record header")?;
                match &mut rec.state {
                    crate::nets::State::Ambiguous { branches, .. } => branches.extend(ids),
                    crate::nets::State::Retired { successors, .. } => successors.extend(ids),
                    crate::nets::State::Active {} => return Err("net record history on active net record".into()),
                }
            }
            WireRecord::ProjectParameter { name, value } => {
                project_parameters.insert(name, value);
            }
            WireRecord::Component(part) => raw_components.push(PendingComponent { part: *part, fields: BTreeMap::new() }),
            WireRecord::ComponentField { id, name, value } => {
                let part = raw_components.last_mut().ok_or("component field without component header")?;
                part.fields.insert(id, crate::schematic::fields::Field { name, value });
            }
            WireRecord::SymDefHeader(h) => {
                let h = *h;
                let key = (h.library.clone(), h.id.clone(), h.revision);
                raw_sym_defs.push((
                    key,
                    SymbolDefinition {
                        provenance: None,
                        library: h.library,
                        id: h.id,
                        name: h.name,
                        revision: h.revision,
                        format_version: h.format_version,
                        behavior: h.behavior,
                        defaults: None,
                        category: None,
                        source: None,
                        simulation: None,
                        reference_prefix: h.reference_prefix,
                        value: h.value,
                        pins: Vec::new(),
                        units: Vec::new(),
                        swap_groups: Default::default(),
                    },
                ));
            }
            WireRecord::SymDefPin(pin) => {
                let (_, def) = raw_sym_defs.last_mut().ok_or("symbol pin without definition header")?;
                def.pins.push((*pin).into());
            }
            WireRecord::SymDefUnitHeader { unit } => {
                let (_, def) = raw_sym_defs.last_mut().ok_or("symbol unit without definition header")?;
                def.units.push(SymbolUnit { unit, pins: Vec::new(), drawing: Vec::new() });
            }
            WireRecord::SymDefUnitPin(pin) => {
                let (_, def) = raw_sym_defs.last_mut().ok_or("symbol unit pin without definition header")?;
                let unit = def.units.last_mut().ok_or("symbol unit pin without unit header")?;
                unit.pins.push((*pin).into());
            }
            WireRecord::SheetHeader { sheet_id, sheet_name, occurrence_id } => {
                raw_sheets.push(PendingSheet {
                    sheet_id,
                    sheet_name,
                    occurrence_id,
                    symbols: Vec::new(),
                    parameters: crate::parameters::Parameters::new(),
                    wires: Vec::new(),
                    junctions: BTreeMap::new(),
                    labels: Vec::new(),
                    net_labels: Vec::new(),
                    subsheets: Vec::new(),
                });
            }
            WireRecord::SheetSymbol(symbol) => {
                let sheet = raw_sheets.last_mut().ok_or("sheet symbol without sheet header")?;
                sheet.symbols.push(*symbol);
            }
            WireRecord::SheetWireHeader(wire) => {
                let wire = *wire;
                let [a, b] = wire.endpoints;
                let sheet = raw_sheets.last_mut().ok_or("sheet wire without sheet header")?;
                sheet.wires.push(Wire {
                    ordinal: wire.ordinal,
                    endpoints: [a.into_endpoint()?, b.into_endpoint()?],
                    bends: wire.has_bends.then(Vec::new),
                    locked: false,
                });
            }
            WireRecord::SheetWireBends(bends) => {
                let sheet = raw_sheets.last_mut().ok_or("sheet wire bends without sheet header")?;
                let wire = sheet.wires.last_mut().ok_or("sheet wire bends without wire header")?;
                wire.bends.get_or_insert_with(Vec::new).extend(bends);
            }
            WireRecord::SheetJunction { id, at } => {
                let sheet = raw_sheets.last_mut().ok_or("sheet junction without sheet header")?;
                sheet.junctions.insert(id, at);
            }
            WireRecord::SheetLabel(label) => {
                let sheet = raw_sheets.last_mut().ok_or("sheet label without sheet header")?;
                sheet.labels.push(*label);
            }
            WireRecord::SheetNetLabel(label) => {
                let sheet = raw_sheets.last_mut().ok_or("sheet net label without sheet header")?;
                sheet.net_labels.push(*label);
            }
            WireRecord::SheetSubsheet(subsheet) => {
                let sheet = raw_sheets.last_mut().ok_or("sheet subsheet without sheet header")?;
                sheet.subsheets.push(*subsheet);
            }
            WireRecord::SheetParameter { name, value } => {
                let sheet = raw_sheets.last_mut().ok_or("sheet parameter without sheet header")?;
                sheet.parameters.insert(name, value);
            }
        }
    }

    let header = header.ok_or("missing width-check stream header")?;
    let ownership = match header.ownership {
        None => Ownership::Legacy,
        Some(reg) => Ownership::Explicit(reg),
    };
    let definitions: BTreeMap<_, _> = fp_defs.into_iter().map(|(key, def)| (key, Arc::new(def))).collect();
    let sym_defs: BTreeMap<_, _> = raw_sym_defs.into_iter().map(|(key, def)| (key, Arc::new(def))).collect();
    let mut components = BTreeMap::new();
    for pending in raw_components {
        let part = pending.part;
        let key = (part.library, part.def_id, part.revision);
        let definition = sym_defs.get(&key).ok_or("missing symbol definition in width-check stream")?.clone();
        components.insert(
            part.ordinal,
            PartInstance {
                definition,
                ordinal: part.ordinal,
                reference_number: part.reference_number,
                reference: part.reference,
                value: part.value,
                designator_locked: false,
                metadata: crate::schematic::fields::Metadata { fields: pending.fields, attributes: Default::default() },
                simulation_source: None,
                part: None,
                no_connects: BTreeMap::new(),
                alternates: Vec::new(),
            },
        );
    }
    let mut units = BTreeMap::new();
    let sheets = if raw_sheets.is_empty() {
        vec![SchematicSheet::empty(header.root_sheet_id, "Sheet 1".into())]
    } else {
        let mut out = Vec::with_capacity(raw_sheets.len());
        for raw in raw_sheets {
            let mut symbols = Vec::with_capacity(raw.symbols.len());
            for sym in raw.symbols {
                let part = components.get(&sym.component).ok_or("missing component for sheet symbol in width-check stream")?;
                units.insert((sym.component, sym.unit.clone()), sym.ordinal);
                symbols.push(SymbolPlacement {
                    definition: part.definition.clone(),
                    ordinal: sym.ordinal,
                    component: sym.component,
                    unit: sym.unit,
                    unit_index: sym.unit_index,
                    position: sym.position,
                    field_layout: Default::default(),
                    rotation: sym.rotation,
                    mirrored: sym.mirrored,
                });
            }
            out.push(SchematicSheet {
                occurrence_id: raw.occurrence_id,
                symbols: Arc::new(symbols),
                wires: Arc::new(raw.wires),
                junctions: Arc::new(raw.junctions),
                labels: Arc::new(raw.labels),
                net_labels: Arc::new(raw.net_labels),
                subsheets: Arc::new(raw.subsheets),
                parameters: Arc::new(raw.parameters),
                ..SchematicSheet::empty(raw.sheet_id, raw.sheet_name)
            });
        }
        out
    };

    let setup = header
        .setup_meta
        .map(|meta| {
            let mut stackup = Stackup::new(meta.stackup_id, setup_strata);
            stackup.finished_thickness_nm = meta.finished_thickness_nm;
            stackup.finished_thickness_tolerance_nm = meta.finished_thickness_tolerance_nm;
            stackup.declared_minimum_thickness_nm = meta.declared_minimum_thickness_nm;
            BoardSetup::from_parts(Vec::new(), setup_layers, stackup)
        })
        .transpose()?;
    let mut board = Board {
        ownership,
        baseline: baseline.map(Arc::new),
        setup,
        impedance_profiles: profiles,
        tracks,
        vias,
        definitions,
        footprints,
        by_component,
        ..Board::default()
    };
    if !local_rows.is_empty() {
        board.local_nets = Arc::new(LocalNets::from_rows(local_rows, &board)?);
    }

    Ok(Project {
        name: header.project_name,
        id: header.project_id,
        numeric_id_high_water: None,
        sheets: Arc::new(sheets),
        sheet_index: 0,
        components: Arc::new(components),
        pin_functions: Arc::default(),
        decoupling: Arc::default(),
        rating_rules: Arc::default(),
        erc_waivers: Arc::default(),
        units: Arc::new(units),
        page_reference_settings: None,
        page_references: Arc::default(),
        schematic_packages: Arc::default(),
        board: Arc::new(board),
        named_graph: Arc::default(),
        asset_payloads: Arc::default(),
        linked_steps: Arc::default(),
        model_storage: Arc::default(),
        rejected_model_assets: Arc::default(),
        board_graphics: Arc::default(),
        board_fill: Arc::default(),
        via_contacts: Arc::default(),
        upgraded_from: None,
        layout: None,
        circuit_use: header.circuit_use,
        net_registry: Arc::new(crate::nets::Registry { records: Arc::new(net_records), pairs: Arc::default() }),
        net_records_proof: Default::default(),
        net_classes: Arc::default(),
        design_rules: Arc::default(),
        parameters: Arc::new(project_parameters),
        assembly_profiles: Arc::default(),
        local_library: Arc::default(),
        lifecycle: Arc::default(),
        output_recipes: Arc::default(),
        simulation_setups: Arc::default(),
        review_comments: Arc::default(),
        owns_comments: false,
        assembly_variants: Arc::default(),
        part_groups: Arc::default(),
        part_group_memberships: Arc::default(),
        prefer_compact_part_groups: false,
    })
}

/// The width comparison itself can return these three refusals after admission.
#[derive(Serialize, Deserialize)]
enum Refusal {
    Missing(String),
    Invalid(String),
    Unavailable(String),
}

/// Worker entry. Snapshot reconstruction and width checking take place off the editor thread;
/// no persistence or editable session authority is granted to the worker.
pub fn execute(params: &str, documents: &str) -> Result<String, String> {
    let params: Value = serde_json::from_str(params).map_err(|e| e.to_string())?;
    let documents: BTreeMap<String, String> = serde_json::from_str(documents).map_err(|e| e.to_string())?;
    let stream = documents.get(STREAM).ok_or_else(|| "missing width-check input stream".to_owned())?;
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(Arc::new(decode_stream(stream)?));
    let report = reader.impedance_width_check(&params).map_err(|error| match error {
        CommandError::NotFound(text) => Refusal::Missing(text),
        CommandError::InvalidParams(text) => Refusal::Invalid(text),
        CommandError::Unavailable(text) => Refusal::Unavailable(text),
        other => Refusal::Unavailable(other.to_string()),
    });
    serde_json::to_string(&report).map_err(|e| e.to_string())
}
