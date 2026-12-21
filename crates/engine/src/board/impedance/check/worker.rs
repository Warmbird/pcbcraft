//! Ephemeral width-check transport. The editor streams only the copper, pad, profile and
//! connectivity inputs needed for this request in bounded per-step batches; only the worker
//! reconstructs the read-only snapshot and runs projection, membership resolution and reporting.
use super::*;
use crate::Project;
use crate::board::definition::{self, FootprintDefinition, RectPad};
use crate::board::identity::{Ownership, Registration};
use crate::board::local_nets::{LocalNets, Row as LocalNetRow};
use crate::board::setup::BoardSetup;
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
const STEP_ITEMS: usize = 32;
/// Maximum UTF-8 bytes copied across the worker boundary in one poll step.
const CHUNK_BYTES: usize = 64 * 1024;

type SymDefKey = (String, String, u32);

/// Input preparation yields after at most `STEP_ITEMS` atomic items (including individual
/// footprint pads and symbol pins) and sends at most `CHUNK_BYTES` per call.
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
    wanted_fp_defs: BTreeSet<definition::Key>,
    current_fp_def: Option<(definition::Key, usize)>,
    wanted_sym_defs: BTreeMap<SymDefKey, Arc<SymbolDefinition>>,
    current_sym_def: Option<SymDefStream>,
    pending: Vec<u8>,
    offset: usize,
    done: bool,
    #[cfg(test)]
    last_step_units: usize,
    #[cfg(test)]
    last_step_pads: usize,
}

struct SymDefStream {
    def: Arc<SymbolDefinition>,
    pin_index: usize,
    unit_index: usize,
    unit_pin_index: usize,
    unit_header_sent: bool,
}

enum StepOutcome {
    Done { cost: usize, pads: usize },
    Defer,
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
            wanted_fp_defs: BTreeSet::new(),
            current_fp_def: None,
            wanted_sym_defs: BTreeMap::new(),
            current_sym_def: None,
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
        let mut started = false;
        while budget > 0 && self.pending.len() < CHUNK_BYTES && !self.done {
            match self.encode_one(budget, started)? {
                StepOutcome::Done { cost, pads } => {
                    let used = cost.max(1);
                    budget = budget.saturating_sub(used);
                    started = true;
                    #[cfg(test)]
                    {
                        self.last_step_units += used;
                        self.last_step_pads += pads;
                    }
                    let _ = pads;
                }
                StepOutcome::Defer => break,
            }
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

    fn encode_one(&mut self, budget: usize, started: bool) -> Result<StepOutcome, String> {
        match self.phase {
            // Phase 0: project/board metadata and independently bounded board setup.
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
                let record = WireRecord::Header(Box::new(WireHeader {
                    project_id: self.project.id,
                    root_sheet_id: self.project.sheets.first().map_or_else(Uuid::nil, |sheet| sheet.sheet_id),
                    ownership,
                    setup: self.project.board.setup.clone(),
                    circuit_use: self.project.circuit_use,
                    baseline_meta,
                }));
                self.push_record(&record)?;
                self.needs_intent = !self.project.board.local_nets.is_empty();
                self.phase = 1;
                self.index = 0;
                Ok(StepOutcome::Done { cost: 1, pads: 0 })
            }
            // Phase 1: saved impedance profiles.
            1 => {
                if let Some(profile) = self.project.board.impedance_profiles.get(self.index) {
                    let cost = 1 + profile.layers.len() / 16;
                    if started && cost > budget {
                        return Ok(StepOutcome::Defer);
                    }
                    let record = WireRecord::Profile(Box::new(profile.clone()));
                    self.push_record(&record)?;
                    self.index += 1;
                    Ok(StepOutcome::Done { cost, pads: 0 })
                } else {
                    self.phase = 2;
                    self.index = 0;
                    Ok(StepOutcome::Done { cost: 1, pads: 0 })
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
                Ok(StepOutcome::Done { cost: 1, pads: 0 })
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
                }
                Ok(StepOutcome::Done { cost: 1, pads: 0 })
            }
            // Phase 4: placed footprints, with mapping entries and pad overrides metered individually.
            4 => {
                let Some(footprint) = self.project.board.footprints().get(self.index) else {
                    self.phase = 5;
                    return Ok(StepOutcome::Done { cost: 1, pads: 0 });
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
                            resolved_reference: footprint.reference_on(&self.project).map(str::to_owned),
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
                        Ok(StepOutcome::Done { cost: 1, pads: 0 })
                    }
                    1 => {
                        if let Some((terminal, pads)) = footprint.mapping.as_ref().and_then(|map| next_str_entry(map, self.key_cursor.as_deref())) {
                            let cost = pads.pads().len().max(1);
                            if started && cost > budget {
                                return Ok(StepOutcome::Defer);
                            }
                            let terminal = terminal.clone();
                            let record = WireRecord::FootprintMapping { terminal: terminal.clone(), pads: pads.clone() };
                            self.push_record(&record)?;
                            self.key_cursor = Some(terminal);
                            Ok(StepOutcome::Done { cost, pads: 0 })
                        } else {
                            self.subphase = 2;
                            self.key_cursor = None;
                            Ok(StepOutcome::Done { cost: 1, pads: 0 })
                        }
                    }
                    _ => {
                        if let Some((pad_number, pad)) = next_str_entry(&footprint.pad_overrides, self.key_cursor.as_deref()) {
                            let cost = pad_cost(pad);
                            if started && cost > budget {
                                return Ok(StepOutcome::Defer);
                            }
                            let pad_number = pad_number.clone();
                            let record =
                                WireRecord::FootprintPadOverride(Box::new(WirePadOverride { pad_number: pad_number.clone(), pad: pad.clone() }));
                            self.push_record(&record)?;
                            self.key_cursor = Some(pad_number);
                            Ok(StepOutcome::Done { cost, pads: 1 })
                        } else {
                            self.index += 1;
                            self.subphase = 0;
                            self.key_cursor = None;
                            Ok(StepOutcome::Done { cost: 1, pads: 0 })
                        }
                    }
                }
            }
            // Phase 5: referenced footprint definitions streamed pad-by-pad without graphics/artwork.
            5 => {
                if let Some((key, pad_index)) = self.current_fp_def.as_mut() {
                    if let Some(pad) = self.project.board.definitions.get(key).and_then(|def| def.pads.get(*pad_index)) {
                        let cost = pad_cost(pad);
                        if started && cost > budget {
                            return Ok(StepOutcome::Defer);
                        }
                        let record = WireRecord::FootprintDefPad(Box::new(pad.clone()));
                        *pad_index += 1;
                        self.push_record(&record)?;
                        return Ok(StepOutcome::Done { cost, pads: 1 });
                    }
                    self.current_fp_def = None;
                    return Ok(StepOutcome::Done { cost: 1, pads: 0 });
                }
                if let Some(key) = self.wanted_fp_defs.first().cloned() {
                    let Some(def) = self.project.board.definitions.get(&key) else {
                        self.wanted_fp_defs.pop_first();
                        return Ok(StepOutcome::Done { cost: 1, pads: 0 });
                    };
                    let cost = 1 + def_header_items(def) / 16;
                    if started && cost > budget {
                        return Ok(StepOutcome::Defer);
                    }
                    self.wanted_fp_defs.pop_first();
                    let record = WireRecord::FootprintDefHeader(Box::new(WireFootprintDefHeader {
                        format: def.format.clone(),
                        library: def.library.clone(),
                        id: def.id.clone(),
                        revision: def.revision,
                        name: def.name.clone(),
                        non_plated_holes: def.non_plated_holes.clone(),
                        mechanical_slots: def.mechanical_slots.clone(),
                        user_layers: def.user_layers.clone(),
                        layer_artwork: def.layer_artwork.clone(),
                        process: def.process,
                        net_ties: def.net_ties.clone(),
                        jumper_groups: def.jumper_groups.clone(),
                        outline_cutouts: def.outline_cutouts.clone(),
                        outline_segments: def.outline_segments.clone(),
                    }));
                    self.push_record(&record)?;
                    self.current_fp_def = Some((key, 0));
                    return Ok(StepOutcome::Done { cost, pads: 0 });
                }
                self.phase = 6;
                self.index = 0;
                self.subphase = 0;
                self.sub_index = 0;
                Ok(StepOutcome::Done { cost: 1, pads: 0 })
            }
            // Phase 6: accepted baseline nets streamed terminal-by-terminal.
            6 => {
                let Some(baseline) = &self.project.board.baseline else {
                    self.phase = 7;
                    self.index = 0;
                    return Ok(StepOutcome::Done { cost: 1, pads: 0 });
                };
                if let Some(net) = baseline.nets.get(self.index) {
                    if self.subphase == 0 {
                        let cost = 1 + net.names.len();
                        if started && cost > budget {
                            return Ok(StepOutcome::Defer);
                        }
                        let record =
                            WireRecord::BaselineNetHeader { display_name: net.display_name.clone(), names: net.names.clone(), origin: net.origin };
                        self.push_record(&record)?;
                        self.subphase = 1;
                        self.sub_index = 0;
                        Ok(StepOutcome::Done { cost, pads: 0 })
                    } else if let Some(term) = net.terminals.get(self.sub_index) {
                        let record = WireRecord::BaselineNetTerminal { component: term.component, terminal: term.terminal.clone() };
                        self.push_record(&record)?;
                        self.sub_index += 1;
                        Ok(StepOutcome::Done { cost: 1, pads: 0 })
                    } else {
                        self.index += 1;
                        self.subphase = 0;
                        self.sub_index = 0;
                        Ok(StepOutcome::Done { cost: 1, pads: 0 })
                    }
                } else if self.needs_intent {
                    self.phase = 7;
                    self.index = 0;
                    Ok(StepOutcome::Done { cost: 1, pads: 0 })
                } else {
                    self.done = true;
                    Ok(StepOutcome::Done { cost: 1, pads: 0 })
                }
            }
            // Phase 7: net registry records (for unbaselined boards or explicit via assignments).
            7 => {
                if (self.needs_intent || self.project.board.baseline.is_none())
                    && let Some(rec) = self.project.net_registry.records.get(self.index)
                {
                    let record = WireRecord::NetRecord(Box::new(WireNetRecord {
                        id: rec.id,
                        generated_number: rec.generated_number,
                        primary: rec.primary.clone(),
                        fallbacks: rec.fallbacks.clone(),
                        state: rec.state.clone(),
                    }));
                    self.push_record(&record)?;
                    self.index += 1;
                } else {
                    self.phase = 8;
                    self.id_cursor = None;
                }
                Ok(StepOutcome::Done { cost: 1, pads: 0 })
            }
            // Phase 8: schematic components (only for unbaselined boards or explicit via assignments).
            8 => {
                if let Some((&ordinal, part)) = next_u64_entry(&self.project.components, self.id_cursor) {
                    let key = (part.definition.library.clone(), part.definition.id.clone(), part.definition.revision());
                    self.wanted_sym_defs.entry(key).or_insert_with(|| part.definition.clone());
                    let record = WireRecord::Component(Box::new(WireComponent {
                        ordinal,
                        library: part.definition.library.clone(),
                        def_id: part.definition.id.clone(),
                        revision: part.definition.revision(),
                        reference_number: part.reference_number,
                        reference: part.reference.clone(),
                        value: part.value.clone(),
                    }));
                    self.push_record(&record)?;
                    self.id_cursor = Some(ordinal);
                } else {
                    self.phase = 9;
                }
                Ok(StepOutcome::Done { cost: 1, pads: 0 })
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
                    return Ok(StepOutcome::Done { cost: 1, pads: 0 });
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
                    return Ok(StepOutcome::Done { cost: 1, pads: 0 });
                }
                self.phase = 10;
                self.index = 0;
                self.subphase = 0;
                self.sub_index = 0;
                self.id_cursor = None;
                Ok(StepOutcome::Done { cost: 1, pads: 0 })
            }
            // Phase 10: schematic sheet connectivity elements.
            _ => {
                let Some(sheet) = self.project.sheets.get(self.index) else {
                    self.done = true;
                    return Ok(StepOutcome::Done { cost: 1, pads: 0 });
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
                        Ok(StepOutcome::Done { cost: 1, pads: 0 })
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
                        }
                        Ok(StepOutcome::Done { cost: 1, pads: 0 })
                    }
                    2 => {
                        if let Some(wire) = sheet.wires.get(self.sub_index) {
                            let cost = 1 + wire.bends.as_ref().map_or(0, Vec::len);
                            if started && cost > budget {
                                return Ok(StepOutcome::Defer);
                            }
                            let record = WireRecord::SheetWire(Box::new(WireSheetWire {
                                ordinal: wire.ordinal,
                                endpoints: [WireEnd::from(wire.endpoints[0]), WireEnd::from(wire.endpoints[1])],
                                bends: wire.bends.clone(),
                            }));
                            self.push_record(&record)?;
                            self.sub_index += 1;
                            Ok(StepOutcome::Done { cost, pads: 0 })
                        } else {
                            self.subphase = 3;
                            self.id_cursor = None;
                            Ok(StepOutcome::Done { cost: 1, pads: 0 })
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
                        Ok(StepOutcome::Done { cost: 1, pads: 0 })
                    }
                    4 => {
                        if let Some(label) = sheet.labels.get(self.sub_index) {
                            let record = WireRecord::SheetLabel(Box::new(label.clone()));
                            self.push_record(&record)?;
                            self.sub_index += 1;
                        } else {
                            self.subphase = 5;
                            self.sub_index = 0;
                        }
                        Ok(StepOutcome::Done { cost: 1, pads: 0 })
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
                        Ok(StepOutcome::Done { cost: 1, pads: 0 })
                    }
                    _ => {
                        if let Some(subsheet) = sheet.subsheets.get(self.sub_index) {
                            let record = WireRecord::SheetSubsheet(Box::new(subsheet.clone()));
                            self.push_record(&record)?;
                            self.sub_index += 1;
                        } else {
                            self.index += 1;
                            self.subphase = 0;
                            self.sub_index = 0;
                        }
                        Ok(StepOutcome::Done { cost: 1, pads: 0 })
                    }
                }
            }
        }
    }
}

fn pad_cost(pad: &RectPad) -> usize {
    1 + pad.pad_stack.as_ref().map_or(0, |stack| stack.copper.len())
}

/// Mechanical, artwork and pad-group entries copied with a footprint definition header. They
/// decide pad copper, net ties, jumpers and mechanical openings, so the worker needs them.
fn def_header_items(def: &FootprintDefinition) -> usize {
    def.non_plated_holes.len()
        + def.mechanical_slots.len()
        + def.user_layers.len()
        + def.layer_artwork.len()
        + def.net_ties.len()
        + def.jumper_groups.len()
        + def.outline_cutouts.len()
        + def.outline_segments.len()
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
struct WireHeader {
    project_id: Uuid,
    root_sheet_id: Uuid,
    ownership: Option<Option<Registration>>,
    setup: Option<BoardSetup>,
    circuit_use: Option<Uuid>,
    baseline_meta: Option<BaselineMeta>,
}

#[derive(Serialize, Deserialize)]
struct WireFootprintHeader {
    id: u64,
    component: u64,
    board_reference: Option<String>,
    resolved_reference: Option<String>,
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
struct WireFootprintDefHeader {
    format: String,
    library: String,
    id: String,
    revision: u32,
    name: String,
    non_plated_holes: Vec<definition::CircularNpth>,
    mechanical_slots: Vec<crate::board::slot::MechanicalSlot>,
    user_layers: Vec<crate::board::user_artwork::Layer>,
    layer_artwork: Vec<crate::board::user_artwork::Artwork>,
    process: Option<crate::board::pad_process::Process>,
    net_ties: Vec<crate::board::pad_groups::Group>,
    jumper_groups: Vec<crate::board::pad_groups::Group>,
    outline_cutouts: Vec<Vec<Point>>,
    outline_segments: Vec<Vec<Point>>,
}

#[derive(Serialize, Deserialize)]
struct WireNetRecord {
    id: Uuid,
    generated_number: Option<u32>,
    primary: crate::nets::Anchor,
    fallbacks: Vec<crate::nets::Anchor>,
    state: crate::nets::State,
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
struct WireSheetWire {
    ordinal: u64,
    endpoints: [WireEnd; 2],
    bends: Option<Vec<Point>>,
}

#[derive(Serialize, Deserialize)]
enum WireRecord {
    Header(Box<WireHeader>),
    Profile(Box<Profile>),
    Track(Box<Track>),
    Via(Box<Via>),
    LocalNet(Box<LocalNetRow>),
    FootprintHeader(Box<WireFootprintHeader>),
    FootprintMapping { terminal: String, pads: PadIds },
    FootprintPadOverride(Box<WirePadOverride>),
    FootprintDefHeader(Box<WireFootprintDefHeader>),
    FootprintDefPad(Box<RectPad>),
    BaselineNetHeader { display_name: Option<String>, names: Vec<String>, origin: Option<NetOrigin> },
    BaselineNetTerminal { component: u64, terminal: String },
    NetRecord(Box<WireNetRecord>),
    Component(Box<WireComponent>),
    SymDefHeader(Box<WireSymDefHeader>),
    SymDefPin(Box<WirePin>),
    SymDefUnitHeader { unit: String },
    SymDefUnitPin(Box<WirePin>),
    SheetHeader { sheet_id: Uuid, sheet_name: String, occurrence_id: Option<Uuid> },
    SheetSymbol(Box<PendingSymbol>),
    SheetWire(Box<WireSheetWire>),
    SheetJunction { id: u64, at: Point },
    SheetLabel(Box<crate::hierarchy::Label>),
    SheetNetLabel(Box<crate::net_labels::Label>),
    SheetSubsheet(Box<crate::hierarchy::SheetSymbol>),
}

struct PendingSheet {
    sheet_id: Uuid,
    sheet_name: String,
    occurrence_id: Option<Uuid>,
    symbols: Vec<PendingSymbol>,
    wires: Vec<Wire>,
    junctions: BTreeMap<u64, Point>,
    labels: Vec<crate::hierarchy::Label>,
    net_labels: Vec<crate::net_labels::Label>,
    subsheets: Vec<crate::hierarchy::SheetSymbol>,
}

fn decode_stream(stream: &str) -> Result<Project, String> {
    let mut header: Option<WireHeader> = None;
    let mut baseline: Option<Baseline> = None;
    let mut profiles = Vec::new();
    let mut tracks = Vec::new();
    let mut vias = Vec::new();
    let mut local_rows: Vec<LocalNetRow> = Vec::new();
    let mut footprints: Vec<Footprint> = Vec::new();
    let mut by_component = BTreeMap::new();
    let mut resolved_refs: Vec<(u64, String)> = Vec::new();
    let mut fp_defs: Vec<(definition::Key, FootprintDefinition)> = Vec::new();
    let mut net_records = Vec::new();
    let mut raw_components: Vec<WireComponent> = Vec::new();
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
            WireRecord::Profile(profile) => profiles.push(*profile),
            WireRecord::Track(track) => tracks.push(*track),
            WireRecord::Via(via) => vias.push(*via),
            WireRecord::LocalNet(row) => local_rows.push(*row),
            WireRecord::FootprintHeader(h) => {
                let h = *h;
                let index = footprints.len();
                if h.component != 0 {
                    by_component.insert(h.component, index);
                    if let Some(reference) = h.resolved_reference {
                        resolved_refs.push((h.component, reference));
                    }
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
            WireRecord::FootprintMapping { terminal, pads } => {
                let footprint = footprints.last_mut().ok_or("footprint mapping without footprint header")?;
                footprint.mapping.get_or_insert_with(BTreeMap::new).insert(terminal, pads);
            }
            WireRecord::FootprintPadOverride(entry) => {
                let entry = *entry;
                let footprint = footprints.last_mut().ok_or("pad override without footprint header")?;
                footprint.pad_overrides.insert(entry.pad_number, entry.pad);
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
                        non_plated_holes: h.non_plated_holes,
                        mechanical_slots: h.mechanical_slots,
                        user_layers: h.user_layers,
                        layer_artwork: h.layer_artwork,
                        fields: Vec::new(),
                        process: h.process,
                        net_ties: h.net_ties,
                        jumper_groups: h.jumper_groups,
                        rule_areas: Vec::new(),
                        assets: Vec::new(),
                        imported_body_models: Vec::new(),
                        reference_images: Vec::new(),
                        outline_cutouts: h.outline_cutouts,
                        outline_segments: h.outline_segments,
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
            WireRecord::FootprintDefPad(pad) => {
                let (_, def) = fp_defs.last_mut().ok_or("footprint pad without definition header")?;
                def.pads.push(*pad);
            }
            WireRecord::BaselineNetHeader { display_name, names, origin } => {
                let base = baseline.as_mut().ok_or("baseline net without baseline header")?;
                base.nets.push(NetState { display_name, terminals: Vec::new(), names, origin });
            }
            WireRecord::BaselineNetTerminal { component, terminal } => {
                let base = baseline.as_mut().ok_or("baseline terminal without baseline header")?;
                let net = base.nets.last_mut().ok_or("baseline terminal without net header")?;
                net.terminals.push(TerminalKey { component, terminal });
            }
            WireRecord::NetRecord(rec) => {
                let rec = *rec;
                net_records.push(crate::nets::Record {
                    id: rec.id,
                    generated_number: rec.generated_number,
                    primary: rec.primary,
                    fallbacks: rec.fallbacks,
                    lineage: Vec::new(),
                    state: rec.state,
                    class_bindings: Vec::new(),
                    authored_intent: Default::default(),
                    appearance: None,
                });
            }
            WireRecord::Component(part) => raw_components.push(*part),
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
            WireRecord::SheetWire(wire) => {
                let wire = *wire;
                let [a, b] = wire.endpoints;
                let sheet = raw_sheets.last_mut().ok_or("sheet wire without sheet header")?;
                sheet.wires.push(Wire {
                    ordinal: wire.ordinal,
                    endpoints: [a.into_endpoint()?, b.into_endpoint()?],
                    bends: wire.bends,
                    locked: false,
                });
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
        }
    }

    let header = header.ok_or("missing width-check stream header")?;
    let ownership = match header.ownership {
        None => Ownership::Legacy,
        Some(reg) => Ownership::Explicit(reg),
    };
    if let Some(base) = baseline.as_mut() {
        for (component, reference) in resolved_refs {
            base.components.entry(component).or_insert_with(|| PartInstanceState {
                library: String::new(),
                definition: String::new(),
                revision: 0,
                reference,
                value: String::new(),
                primary_quantity: None,
                terminals: Vec::new(),
                package: None,
            });
        }
    }
    let definitions: BTreeMap<_, _> = fp_defs.into_iter().map(|(key, def)| (key, Arc::new(def))).collect();
    let sym_defs: BTreeMap<_, _> = raw_sym_defs.into_iter().map(|(key, def)| (key, Arc::new(def))).collect();
    let mut components = BTreeMap::new();
    for part in raw_components {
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
                metadata: Default::default(),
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
                ..SchematicSheet::empty(raw.sheet_id, raw.sheet_name)
            });
        }
        out
    };

    let mut board = Board {
        ownership,
        baseline: baseline.map(Arc::new),
        setup: header.setup,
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
        name: String::new(),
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
        parameters: Arc::default(),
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
