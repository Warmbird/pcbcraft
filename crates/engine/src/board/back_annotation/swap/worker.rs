//! Same-build swap transport. The editor retains the source and publication capability.
use std::{cmp::Ordering, collections::VecDeque};

use super::*;
use crate::persistence::{Documents, assets, decode_documents, encode_documents};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "terminal-swap\n";
const ERROR_PREFIX: &str = "terminal-swap-error\n";
const MAX_WIRE_BYTES: usize = 128 * 1024 * 1024;
const WIRE_LIMIT_ERROR: &str = "Terminal swap worker message exceeds its bound";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    nonce: Uuid,
    target: BoardTarget,
    revision: u64,
    params: Value,
    defer_net_reconciliation: bool,
    outer_relations: bool,
    documents: BTreeMap<String, String>,
    #[serde(default)]
    binary_documents: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct RequestHeader<'a> {
    nonce: Uuid,
    target: BoardTarget,
    revision: u64,
    params: &'a Value,
    defer_net_reconciliation: bool,
    outer_relations: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    nonce: Uuid,
    result: Result<Checked, Refusal>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checked {
    patch: Patch,
    highest: u64,
    report: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Patch {
    component: u64,
    no_connects: Option<Vec<crate::no_connect::Intent>>,
    adopt_no_connect_metadata: bool,
    adopt_watermark: bool,
    sheets: Vec<SheetPatch>,
    registry_anchors: Vec<RegistryAnchorPatch>,
    baseline: BaselinePatch,
    pins: BTreeMap<String, String>,
    terminals: Vec<(Value, Value)>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SheetPatch {
    sheet: Uuid,
    units: Vec<(u64, String)>,
    pin_slots: Vec<(u64, BTreeMap<String, String>)>,
    wires: Vec<(u64, [Value; 2])>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryAnchorPatch {
    index: usize,
    id: Uuid,
    primary: crate::nets::Anchor,
    fallbacks: Vec<crate::nets::Anchor>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BaselinePatch {
    format: String,
    source: update::SourceCapture,
    removed_components: Vec<u64>,
    changed_components: BTreeMap<u64, update::PartInstanceState>,
    removed_nets: Vec<usize>,
    added_nets: Vec<NetState>,
}

#[derive(Serialize, Deserialize)]
enum Refusal {
    Invalid(String),
    Unavailable(String),
    NotFound(String),
    CapExceeded(String),
}

impl From<CommandError> for Refusal {
    fn from(error: CommandError) -> Self {
        match error {
            CommandError::InvalidParams(message) => Self::Invalid(message),
            CommandError::NotFound(message) => Self::NotFound(message),
            CommandError::CapExceeded(message) => Self::CapExceeded(message),
            other => Self::Unavailable(other.to_string()),
        }
    }
}

impl From<Refusal> for CommandError {
    fn from(error: Refusal) -> Self {
        match error {
            Refusal::Invalid(message) => Self::InvalidParams(message),
            Refusal::Unavailable(message) => Self::Unavailable(message),
            Refusal::NotFound(message) => Self::NotFound(message),
            Refusal::CapExceeded(message) => Self::CapExceeded(message),
        }
    }
}

struct SerializeRequest {
    nonce: Uuid,
    out: String,
    pending: VecDeque<(String, Vec<u8>)>,
    binary: VecDeque<(String, Arc<[u8]>)>,
    current_binary: Option<(Arc<[u8]>, usize)>,
    in_binary: bool,
    current: Option<(Vec<u8>, usize)>,
    first: bool,
}

impl SerializeRequest {
    /// Incrementally serialize UTF-8 documents and base64-encoded packaged assets within a bounded byte budget.
    fn step(&mut self, budget: usize) -> Result<bool, String> {
        let mut remaining = budget.saturating_mul(2048).max(4096);
        while remaining > 0 {
            if !self.in_binary {
                if self.current.is_none() {
                    let Some((path, bytes)) = self.pending.pop_front() else {
                        self.in_binary = true;
                        self.first = true;
                        self.out.push_str("},\"binary_documents\":{");
                        if self.out.len() > PREFIX.len() + MAX_WIRE_BYTES {
                            return Err(WIRE_LIMIT_ERROR.into());
                        }
                        continue;
                    };
                    if !self.first {
                        self.out.push(',');
                    }
                    self.first = false;
                    let key = serde_json::to_string(&path).map_err(|error| error.to_string())?;
                    self.out.push_str(&key);
                    self.out.push_str(":\"");
                    self.current = Some((bytes, 0));
                }
                let Some((bytes, offset)) = &mut self.current else {
                    continue;
                };
                let take = remaining.min(bytes.len().saturating_sub(*offset));
                let end = *offset + take;
                let slice = &bytes[*offset..end];
                let valid = match std::str::from_utf8(slice) {
                    Ok(text) => text,
                    Err(error) if error.error_len().is_none() && end < bytes.len() => {
                        if error.valid_up_to() == 0 {
                            return Ok(false);
                        }
                        std::str::from_utf8(&slice[..error.valid_up_to()]).map_err(|err| err.to_string())?
                    }
                    Err(error) => return Err(error.to_string()),
                };
                if !valid.is_empty() {
                    let escaped = serde_json::to_string(valid).map_err(|error| error.to_string())?;
                    let inner = escaped.strip_prefix('"').and_then(|s| s.strip_suffix('"')).ok_or("Bad JSON string encoding")?;
                    self.out.push_str(inner);
                    *offset += valid.len();
                    remaining = remaining.saturating_sub(valid.len());
                }
                if self.out.len() > PREFIX.len() + MAX_WIRE_BYTES {
                    return Err(WIRE_LIMIT_ERROR.into());
                }
                if *offset >= bytes.len() {
                    self.out.push('"');
                    self.current = None;
                    if self.out.len() > PREFIX.len() + MAX_WIRE_BYTES {
                        return Err(WIRE_LIMIT_ERROR.into());
                    }
                } else if valid.len() < take {
                    return Ok(false);
                }
            } else {
                if self.current_binary.is_none() {
                    let Some((path, bytes)) = self.binary.pop_front() else {
                        return Ok(true);
                    };
                    if !self.first {
                        self.out.push(',');
                    }
                    self.first = false;
                    let key = serde_json::to_string(&path).map_err(|error| error.to_string())?;
                    self.out.push_str(&key);
                    self.out.push_str(":\"");
                    self.current_binary = Some((bytes, 0));
                }
                let Some((bytes, offset)) = &mut self.current_binary else {
                    return Ok(true);
                };
                let avail = bytes.len().saturating_sub(*offset);
                let take = if avail <= remaining {
                    avail
                } else {
                    let aligned = (remaining / 3) * 3;
                    if aligned == 0 {
                        return Ok(false);
                    }
                    aligned
                };
                if take > 0 {
                    self.out.push_str(&STANDARD.encode(&bytes[*offset..*offset + take]));
                    *offset += take;
                    remaining = remaining.saturating_sub(take);
                }
                if self.out.len() > PREFIX.len() + MAX_WIRE_BYTES {
                    return Err(WIRE_LIMIT_ERROR.into());
                }
                if *offset >= bytes.len() {
                    self.out.push('"');
                    self.current_binary = None;
                    if self.out.len() > PREFIX.len() + MAX_WIRE_BYTES {
                        return Err(WIRE_LIMIT_ERROR.into());
                    }
                }
            }
        }
        Ok(self.in_binary && self.current_binary.is_none() && self.binary.is_empty())
    }
}

enum CaptureState {
    Idle,
    Encoding(Box<DocumentsEncoder>),
    Serializing(SerializeRequest),
}

pub(super) struct Bridge {
    request: Arc<()>,
    params: Value,
    defer_net_reconciliation: bool,
    relation_stage: RelationStage,
    capture: CaptureState,
    retained_models: bool,
    nonce: Option<Uuid>,
}

impl Bridge {
    pub(super) fn new(request: Arc<()>, params: Value, defer_net_reconciliation: bool, relation_stage: RelationStage) -> Self {
        Self { request, params, defer_net_reconciliation, relation_stage, capture: CaptureState::Idle, retained_models: false, nonce: None }
    }
}

impl TerminalSwapJob {
    /// Advance source-document capture or request JSON serialization by one bounded batch.
    /// The worker performs the complete candidate transformation, graph validation and encode.
    pub fn capture_browser_request(&mut self, budget: usize) -> Result<Option<String>, String> {
        if self.browser.nonce.is_some() || self.browser.params.is_null() {
            return Err("Terminal swap worker request already sent".into());
        }
        if budget == 0 {
            return Ok(None);
        }
        // Do not run the native candidate continuation on the browser editor thread.
        self.candidate = None;
        if matches!(self.browser.capture, CaptureState::Idle) {
            self.browser.capture = CaptureState::Encoding(Box::new(DocumentsEncoder::validate_save(self.source.snapshot.clone())));
        }
        if let CaptureState::Encoding(encoder) = &mut self.browser.capture {
            let Some(documents) = encoder.step(budget)? else { return Ok(None) };
            let nonce = crate::fresh_id().map_err(|error| error.to_string())?;
            let header = serde_json::to_string(&RequestHeader {
                nonce,
                target: self.source.target(),
                revision: self.source.revision(),
                params: &self.browser.params,
                defer_net_reconciliation: self.browser.defer_net_reconciliation,
                outer_relations: self.browser.relation_stage == RelationStage::Outer,
            })
            .map_err(|error| error.to_string())?;
            let prefix = header.strip_suffix('}').ok_or("Bad swap worker request header")?;
            let mut out = String::with_capacity(PREFIX.len() + prefix.len() + 32);
            out.push_str(PREFIX);
            out.push_str(prefix);
            out.push_str(",\"documents\":{");
            if out.len() > PREFIX.len() + MAX_WIRE_BYTES {
                self.browser.capture = CaptureState::Idle;
                return Err(WIRE_LIMIT_ERROR.into());
            }
            let mut pending = VecDeque::new();
            let mut binary = VecDeque::new();
            for (path, bytes) in documents {
                if assets::is_model_asset_path(&path) {
                    self.browser.retained_models = true;
                    continue;
                }
                if assets::is_asset_path(&path) {
                    let payload = self.source.snapshot.asset_payloads.get(&path).ok_or("Missing swap asset payload")?;
                    binary.push_back((path, payload.clone()));
                } else {
                    pending.push_back((path, bytes));
                }
            }
            self.browser.capture = CaptureState::Serializing(SerializeRequest {
                nonce,
                out,
                pending,
                binary,
                current_binary: None,
                in_binary: false,
                current: None,
                first: true,
            });
            return Ok(None);
        }
        if let CaptureState::Serializing(state) = &mut self.browser.capture {
            match state.step(budget) {
                Ok(false) => return Ok(None),
                Ok(true) => {
                    let CaptureState::Serializing(mut done) = std::mem::replace(&mut self.browser.capture, CaptureState::Idle) else {
                        return Err("Missing swap worker request serializer".into());
                    };
                    done.out.push_str("}}");
                    if done.out.len() > PREFIX.len() + MAX_WIRE_BYTES {
                        return Err(WIRE_LIMIT_ERROR.into());
                    }
                    self.browser.nonce = Some(done.nonce);
                    self.browser.params = Value::Null;
                    return Ok(Some(done.out));
                }
                Err(error) => {
                    self.browser.capture = CaptureState::Idle;
                    return Err(error);
                }
            }
        }
        Ok(None)
    }

    /// Preserve the original project allocation and request authority. The host resumes
    /// `step` after this call, including for a refusal, and collects the result once.
    pub fn accept_browser_response(&mut self, response: &str) -> Result<(), String> {
        if self.browser.nonce.is_none() {
            return Err("Obsolete or foreign terminal swap worker reply".into());
        }
        if let Some(error) = response.strip_prefix(ERROR_PREFIX) {
            self.browser.nonce = None;
            return Err(error.to_owned());
        }
        let Response { nonce, result } = decode(response)?;
        if self.browser.nonce != Some(nonce) {
            return Err("Obsolete or foreign terminal swap worker reply".into());
        }
        self.browser.nonce = None;
        let Checked { patch, highest, mut report } = match result {
            Ok(checked) => checked,
            Err(error) => {
                self.result = Some(Err(error.into()));
                self.done = true;
                return Ok(());
            }
        };
        let (mut next, mut baseline) = patch.apply(&self.source.snapshot, highest)?;
        let token = crate::fresh_id().map_err(|error| error.to_string())?;
        report["back_annotation_preview"]["plan_token"] = json!(token);
        let source = self.source.clone();
        let request = self.browser.request.clone();
        let retained_models = self.browser.retained_models;
        self.candidate = Some(Box::pin(async move {
            // The isolated worker could hash only the transported documents. Capture the
            // reconstructed schematic with the *previous* baseline and original model bytes
            // before attaching the new one, just as in native preparation.
            if retained_models {
                baseline.source = update::capture_source_batched(next.clone()).await?;
            }
            Arc::make_mut(&mut Arc::make_mut(&mut next).board).baseline = Some(Arc::new(baseline));
            let plan = CachedSwap { source, token, next, highest };
            Ok(PreparedTerminalSwap { plan, request, report, pins: BTreeMap::new(), terminals: BTreeMap::new() })
        }));
        Ok(())
    }
}

/// Dispatch only this request type; the existing isolated worker host retires on cancellation.
pub fn execute(request: &str) -> Option<String> {
    let payload = request.strip_prefix(PREFIX)?;
    let result = (|| {
        let request: Request = decode(payload)?;
        let nonce = request.nonce;
        encode(&Response { nonce, result: check(request) })
    })();
    Some(result.unwrap_or_else(|error| format!("{ERROR_PREFIX}{error}")))
}

fn check(request: Request) -> Result<Checked, Refusal> {
    let mut documents: Documents = request.documents.into_iter().map(|(path, text)| (path, text.into_bytes())).collect();
    for (path, encoded) in request.binary_documents {
        if documents.contains_key(&path) {
            return Err(Refusal::Invalid(format!("Duplicate swap worker document: {path}")));
        }
        let bytes = STANDARD.decode(encoded.as_bytes()).map_err(|error| Refusal::Invalid(error.to_string()))?;
        documents.insert(path, bytes);
    }
    let snapshot = decode_documents(&documents).map_err(Refusal::Invalid)?;
    let effective = snapshot.board_view(request.target).ok_or_else(|| Refusal::Invalid("Unknown swap worker board".into()))?.effective_rules();
    let source = Source {
        fill_authority: snapshot.fill_authority(),
        fill_slot_stamp: None,
        snapshot: snapshot.clone(),
        session: Arc::new(()),
        opening: 0,
        revision: request.revision,
        target: request.target,
        effective,
    };
    let relation_stage = if request.outer_relations { RelationStage::Outer } else { RelationStage::Raw };
    let mut candidate =
        std::pin::pin!(TerminalSwapJob::prepare(source, Arc::new(()), request.params, request.defer_net_reconciliation, relation_stage));
    let preview = loop {
        if let Poll::Ready(result) = candidate.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            break result?;
        }
    };
    encode_documents(preview.plan.next.clone()).map_err(Refusal::Invalid)?;
    let part = preview.report["back_annotation_preview"]["changes"][0]["part_instance"]
        .as_str()
        .and_then(|id| id.strip_prefix("component-"))
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| Refusal::Invalid("Missing swap result component".into()))?;
    let patch = Patch::between(&snapshot, &preview.plan.next, part, preview.pins, preview.terminals).map_err(Refusal::Invalid)?;
    Ok(Checked { patch, highest: preview.plan.highest, report: preview.report })
}

fn encode<T: Serialize>(message: &T) -> Result<String, String> {
    let data = serde_json::to_string(message).map_err(|error| error.to_string())?;
    if data.len() > MAX_WIRE_BYTES {
        return Err(WIRE_LIMIT_ERROR.into());
    }
    Ok(data)
}

fn decode<T: serde::de::DeserializeOwned>(message: &str) -> Result<T, String> {
    if message.len() > MAX_WIRE_BYTES {
        return Err(WIRE_LIMIT_ERROR.into());
    }
    serde_json::from_str(message).map_err(|error| error.to_string())
}

fn registry_anchor_patches(source: &crate::nets::Registry, candidate: &crate::nets::Registry) -> Result<Vec<RegistryAnchorPatch>, String> {
    if source.records.len() != candidate.records.len() || source.pairs != candidate.pairs {
        return Err("Swap changed net registry structure".into());
    }
    let mut patches = Vec::new();
    for (index, (before, after)) in source.records.iter().zip(candidate.records.iter()).enumerate() {
        if before.id != after.id
            || before.generated_number != after.generated_number
            || before.lineage != after.lineage
            || before.state != after.state
            || before.class_bindings != after.class_bindings
            || before.authored_intent != after.authored_intent
            || before.appearance != after.appearance
        {
            return Err("Swap changed unexpected net registry fields".into());
        }
        if before.primary != after.primary || before.fallbacks != after.fallbacks {
            patches.push(RegistryAnchorPatch { index, id: after.id, primary: after.primary.clone(), fallbacks: after.fallbacks.clone() });
        }
    }
    Ok(patches)
}

impl BaselinePatch {
    fn between(before: &Baseline, after: &Baseline) -> Result<Self, String> {
        if before.project != after.project || before.board != after.board {
            return Err("Swap changed board baseline identity".into());
        }
        let mut removed_components = Vec::new();
        for id in before.components.keys() {
            if !after.components.contains_key(id) {
                removed_components.push(*id);
            }
        }
        let mut changed_components = BTreeMap::new();
        for (&id, state) in &after.components {
            if before.components.get(&id) != Some(state) {
                changed_components.insert(id, state.clone());
            }
        }
        if !before.nets.windows(2).all(|pair| pair[0].terminals < pair[1].terminals)
            || !after.nets.windows(2).all(|pair| pair[0].terminals < pair[1].terminals)
        {
            return Err("Swap baseline nets are not canonically sorted".into());
        }
        let mut removed_nets = Vec::new();
        let mut added_nets = Vec::new();
        let (mut i, mut j) = (0, 0);
        while i < before.nets.len() && j < after.nets.len() {
            let left = &before.nets[i];
            let right = &after.nets[j];
            if left == right {
                i += 1;
                j += 1;
            } else {
                match left.terminals.cmp(&right.terminals) {
                    Ordering::Less => {
                        removed_nets.push(i);
                        i += 1;
                    }
                    Ordering::Greater => {
                        added_nets.push(right.clone());
                        j += 1;
                    }
                    Ordering::Equal => {
                        removed_nets.push(i);
                        added_nets.push(right.clone());
                        i += 1;
                        j += 1;
                    }
                }
            }
        }
        removed_nets.extend(i..before.nets.len());
        added_nets.extend(after.nets[j..].iter().cloned());
        Ok(Self { format: after.format.clone(), source: after.source.clone(), removed_components, changed_components, removed_nets, added_nets })
    }

    fn apply(self, accepted: &Baseline) -> Result<Baseline, String> {
        if !self.removed_nets.windows(2).all(|pair| pair[0] < pair[1]) || self.removed_nets.last().is_some_and(|&index| index >= accepted.nets.len())
        {
            return Err("Invalid swap baseline net removals".into());
        }
        if !self.added_nets.windows(2).all(|pair| pair[0].terminals < pair[1].terminals) {
            return Err("Invalid swap baseline net additions".into());
        }
        let mut components = accepted.components.clone();
        for id in self.removed_components {
            components.remove(&id);
        }
        components.extend(self.changed_components);
        let mut nets = Vec::with_capacity(accepted.nets.len().saturating_sub(self.removed_nets.len()).saturating_add(self.added_nets.len()));
        let mut removed = self.removed_nets.into_iter().peekable();
        let mut added = self.added_nets.into_iter().peekable();
        for (index, net) in accepted.nets.iter().enumerate() {
            if removed.peek() == Some(&index) {
                removed.next();
                continue;
            }
            while let Some(next_added) = added.peek() {
                match next_added.terminals.cmp(&net.terminals) {
                    Ordering::Less => {
                        if let Some(item) = added.next() {
                            nets.push(item);
                        }
                    }
                    Ordering::Equal => return Err("Duplicate swap baseline net".into()),
                    Ordering::Greater => break,
                }
            }
            nets.push(net.clone());
        }
        nets.extend(added);
        Ok(Baseline { format: self.format, project: accepted.project, board: accepted.board, source: self.source, components, nets })
    }
}

impl Patch {
    fn between(
        source: &Project,
        candidate: &Project,
        component: u64,
        pins: BTreeMap<String, String>,
        terminals: BTreeMap<Terminal, Terminal>,
    ) -> Result<Self, String> {
        let mut sheets = Vec::new();
        for (before, after) in source.sheets.iter().zip(candidate.sheets.iter()) {
            let units = before
                .symbols
                .iter()
                .zip(after.symbols.iter())
                .filter(|(a, b)| a.unit != b.unit)
                .map(|(_, placement)| (placement.ordinal, placement.unit.clone()))
                .collect::<Vec<_>>();
            let pin_slots = before
                .symbols
                .iter()
                .zip(after.symbols.iter())
                .filter(|(a, b)| a.pin_slots != b.pin_slots)
                .map(|(_, placement)| (placement.ordinal, placement.pin_slots.clone()))
                .collect::<Vec<_>>();
            let wires = before
                .wires
                .iter()
                .zip(after.wires.iter())
                .filter(|(a, b)| a.endpoints != b.endpoints)
                .map(|(_, wire)| (wire.ordinal(), wire.endpoints.map(WireEndpoint::inspect)))
                .collect::<Vec<_>>();
            if !units.is_empty() || !pin_slots.is_empty() || !wires.is_empty() {
                sheets.push(SheetPatch { sheet: after.sheet_id, units, pin_slots, wires });
            }
        }
        let before_baseline = source.board.baseline.as_deref().ok_or("Missing source baseline")?;
        let after_baseline = candidate.board.baseline.as_deref().ok_or("Missing candidate baseline")?;
        let baseline = BaselinePatch::between(before_baseline, after_baseline)?;
        let registry_anchors = registry_anchor_patches(&source.net_registry, &candidate.net_registry)?;
        let adopt_no_connect_metadata = candidate.no_connect_count() > 0;
        let adopt_watermark = adopt_no_connect_metadata || candidate.components.values().any(|part| !part.metadata.is_empty());
        Ok(Self {
            component,
            no_connects: crate::no_connect::write_intents(&candidate.components.get(&component).ok_or("Missing swap component")?.no_connects),
            adopt_no_connect_metadata,
            adopt_watermark,
            sheets,
            registry_anchors,
            baseline,
            pins,
            terminals: terminals.into_iter().map(|(from, to)| (from.inspect(), to.inspect())).collect(),
        })
    }

    fn apply(self, source: &Project, highest: u64) -> Result<(Arc<Project>, Baseline), String> {
        let mut next = source.clone();
        // Remove both old role indices before installing the replacements (the keys are swapped).
        let mut units = Vec::new();
        for patch in self.sheets {
            let sheet = Arc::make_mut(&mut next.sheets).iter_mut().find(|sheet| sheet.sheet_id == patch.sheet).ok_or("Missing swap sheet")?;
            for (ordinal, unit) in patch.units {
                let index = sheet.symbols.binary_search_by_key(&ordinal, |placement| placement.ordinal).map_err(|_| "Missing swap symbol")?;
                let placement = Arc::make_mut(&mut sheet.symbols).get_mut(index).ok_or("Missing swap symbol")?;
                if placement.component != self.component {
                    return Err("Foreign swap symbol".into());
                }
                let unit_index = placement.definition.units.iter().position(|role| role.unit_id() == unit).ok_or("Missing swap unit")?;
                units.push((std::mem::replace(&mut placement.unit, unit), placement.unit.clone(), ordinal));
                placement.unit_index = unit_index;
            }
            for (ordinal, slots) in patch.pin_slots {
                let index = sheet.symbols.binary_search_by_key(&ordinal, |placement| placement.ordinal).map_err(|_| "Missing swap symbol")?;
                let placement = Arc::make_mut(&mut sheet.symbols).get_mut(index).ok_or("Missing swap symbol")?;
                if placement.component != self.component {
                    return Err("Foreign swap symbol".into());
                }
                placement.pin_slots = slots;
            }
            for (ordinal, [a, b]) in patch.wires {
                let index = sheet.wires.binary_search_by_key(&ordinal, |wire| wire.ordinal()).map_err(|_| "Missing swap wire")?;
                let wire = Arc::make_mut(&mut sheet.wires).get_mut(index).ok_or("Missing swap wire")?;
                wire.endpoints = [WireEndpoint::parse(&a).ok_or("Bad swap endpoint")?, WireEndpoint::parse(&b).ok_or("Bad swap endpoint")?];
            }
        }
        // Invalidate every sheet's cached connectivity, matching native preparation
        // and invalidate_net_presentation so cross-sheet presentation never stays stale.
        for sheet in Arc::make_mut(&mut next.sheets) {
            sheet.connectivity = Arc::default();
        }
        if !units.is_empty() {
            let map = Arc::make_mut(&mut next.units);
            for (old, _, _) in &units {
                map.remove(&(self.component, old.clone()));
            }
            for (_, new, ordinal) in units {
                map.insert((self.component, new), ordinal);
            }
        }
        let part = Arc::make_mut(&mut next.components).get_mut(&self.component).ok_or("Missing swap component")?;
        let part_id = part.id();
        part.no_connects = self.no_connects.map(crate::no_connect::read_intents).transpose()?.unwrap_or_default();
        let mut terminals = BTreeMap::new();
        for (from, to) in self.terminals {
            let from = Terminal::parse(&from).ok_or("Bad swap terminal")?;
            let to = Terminal::parse(&to).ok_or("Bad swap terminal")?;
            terminals.insert(from, to);
        }
        crate::review_comments::follow_terminals(&mut next.review_comments, &terminals);
        crate::simulation_setup::follow_terminals(&mut next.simulation_setups, &terminals);
        crate::no_connect::follow_open_pins(&mut next.erc_waivers, &part_id, &self.pins);
        crate::decoupling::follow_pins(&mut next.decoupling, self.component, &self.pins);
        next.validate_simulation_setups()?;
        next.named_graph = Arc::default();
        if !self.registry_anchors.is_empty() {
            let mut registry = (*source.net_registry).clone();
            for anchor in self.registry_anchors {
                let record = Arc::make_mut(&mut registry.records)
                    .get_mut(anchor.index)
                    .filter(|record| record.id == anchor.id)
                    .ok_or("Missing swap net record")?;
                record.primary = anchor.primary;
                record.fallbacks = anchor.fallbacks;
            }
            next.net_registry = Arc::new(registry);
        }
        let accepted = source.board.baseline.as_deref().ok_or("Missing accepted swap baseline")?;
        let baseline = self.baseline.apply(accepted)?;
        if self.adopt_no_connect_metadata {
            if next.layout.is_none() {
                next = next.with_board_folders(".")?;
            }
            if !next.has_sheet_occurrences() {
                next = next.with_sheet_occurrences()?;
            }
        }
        next.refresh_board_folder();
        if next.numeric_id_high_water.is_some() || self.adopt_watermark {
            next.numeric_id_high_water = Some(next.numeric_id_high_water.unwrap_or(0).max(highest));
        }
        Ok((Project::with_allocation_watermark(Arc::new(next), source.numeric_id_high_water), baseline))
    }
}
