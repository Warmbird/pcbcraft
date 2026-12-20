//! Same-build, disposable browser worker protocol. Never run a rule while preparing its input.
use super::{Project, RULES, Report, RuleResult, RuleRun, report};
use crate::persistence::{DocumentsEncoder, PackedEncoder, decode_packed};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize};
use std::sync::Arc;
use uuid::Uuid;

/// Preserve static diagnostic identifiers without leaking worker-provided strings.
pub(crate) type Label = &'static str;

fn known<E: serde::de::Error>(name: &str) -> Result<Label, E> {
    const LABELS: &[Label] = &[
        "error",
        "warning",
        "no_connect_connected",
        "no_connect_missing_target",
        "no_connect_incompatible_terminal",
        "no_connect_not_dangling",
        "unconnected_pin",
        "dangling_wire",
        "bus_entry_off_bus",
        "bus_entry_several_buses",
        "bus_entry_unconnected",
        "bus_entry_unlabeled",
        "bus_entry_not_member",
        "bus_entry_ambiguous",
        "bus_entry_several_nets",
        "bus_unnamed",
        "bus_label_conflict",
        super::hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL,
        super::undriven_input::RULE_ID,
        super::multiply_driven::RULE_ID,
        super::pin_conflict::RULE_ID,
    ];
    LABELS.iter().copied().find(|id| *id == name).ok_or_else(|| E::custom("unknown ERC diagnostic identifier"))
}

pub(crate) fn label<'de, D: Deserializer<'de>>(de: D) -> Result<Label, D::Error> {
    known(&String::deserialize(de)?)
}

pub(crate) fn labels<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<Label>, D::Error> {
    Vec::<String>::deserialize(de)?.iter().map(|s| known(s)).collect()
}

pub(super) fn conflict_reason<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Label>, D::Error> {
    let reason = String::deserialize(de)?;
    super::conflict_table::ConflictTable::default_cells()
        .filter_map(|cell| cell.reason)
        .find(|text| *text == reason)
        .map(Some)
        .ok_or_else(|| serde::de::Error::custom("unknown pin conflict reason"))
}

/// Reuse the browser download encoders, including split-sheet and bus formats.
pub(super) enum Capture {
    Documents(Box<DocumentsEncoder>),
    Packing(Box<PackedEncoder>),
    Encoding { id: Uuid, bytes: Vec<u8>, offset: usize, payload: String },
    Sent(Uuid),
}

impl Capture {
    pub(super) fn new(snapshot: Arc<Project>) -> Self {
        Self::Documents(Box::new(DocumentsEncoder::new(snapshot)))
    }

    pub(super) fn step(&mut self, revision: u64) -> Result<Option<String>, String> {
        match self {
            Self::Documents(encoder) => {
                if let Some(docs) = encoder.step(64)? {
                    *self = Self::Packing(Box::new(PackedEncoder::new(docs)?));
                }
                Ok(None)
            }
            Self::Packing(encoder) => {
                let Some(bytes) = encoder.step()? else { return Ok(None) };
                let id = crate::fresh_id().map_err(|e| e.to_string())?;
                let mut payload = format!("erc:{id}:{revision}:");
                payload.reserve(bytes.len().div_ceil(3) * 4);
                *self = Self::Encoding { id, bytes, offset: 0, payload };
                Ok(None)
            }
            Self::Encoding { id, bytes, offset, payload } => {
                // Keep every non-final chunk on a base64 triplet boundary.
                let end = (*offset + 48 * 1024).min(bytes.len());
                STANDARD.encode_string(&bytes[*offset..end], payload);
                *offset = end;
                if end < bytes.len() {
                    return Ok(None);
                }
                let request = std::mem::take(payload);
                *self = Self::Sent(*id);
                Ok(Some(request))
            }
            Self::Sent(_) => Err("ERC request already dispatched".into()),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Response {
    request: Uuid,
    project: Uuid,
    revision: u64,
    // Error totals include truncated rows and are deliberately absent from public report JSON.
    results: Vec<(RuleResult, usize)>,
}

/// Worker entry point. Decoding, connectivity reconstruction and all evaluators run in isolation.
pub fn execute_worker(request: &str, progress: &mut dyn FnMut(usize)) -> Result<String, String> {
    let mut fields = request.splitn(3, ':');
    let request = Uuid::parse_str(fields.next().unwrap_or_default()).map_err(|e| e.to_string())?;
    let revision = fields.next().ok_or("Missing ERC revision")?.parse::<u64>().map_err(|e| e.to_string())?;
    let bytes = STANDARD.decode(fields.next().ok_or("Missing ERC snapshot")?).map_err(|e| e.to_string())?;
    let project = decode_packed(&bytes)?.project;
    let mut rules = Vec::with_capacity(RULES.len());
    for rule in RULES {
        rules.push(super::rule_run(rule, &project, revision));
        progress(rules.len());
    }
    // Apply the shared frame budget before transferring any detail to the UI.
    let fitted = report(&project, revision, rules);
    let results = fitted
        .rules
        .into_iter()
        .map(|run| {
            let errors = run.result.total_errors();
            (run.result, errors)
        })
        .collect();
    serde_json::to_string(&Response { request, project: project.id(), revision, results }).map_err(|e| e.to_string())
}

pub(super) fn decode(response: &str, id: Uuid, project: &Project, revision: u64) -> Result<Report, String> {
    let reply: Response = serde_json::from_str(response).map_err(|e| e.to_string())?;
    if reply.request != id || reply.project != project.id() || reply.revision != revision || reply.results.len() != RULES.len() {
        return Err("ERC worker returned a different run".into());
    }
    let mut rules = Vec::with_capacity(RULES.len());
    for (rule, (mut result, errors)) in RULES.iter().zip(reply.results) {
        if errors > result.total_findings() {
            return Err("Invalid ERC error count".into());
        }
        match &mut result {
            RuleResult::NoConnectCheck(r) if rule.id == super::NO_CONNECT.id && r.project == project.id() && r.revision == revision => {
                r.total_errors = errors;
            }
            RuleResult::BusCheck(r) if rule.id == super::BUS.id => r.total_errors = errors,
            RuleResult::HierarchyPairing(r) if rule.id == super::HIERARCHY_PAIRING.id && r.project == project.id() && r.revision == revision => {}
            RuleResult::UndrivenInputCheck(r) if rule.id == super::UNDRIVEN_INPUT.id && r.project == project.id() && r.revision == revision => {}
            RuleResult::MultiplyDrivenCheck(r) if rule.id == super::MULTIPLY_DRIVEN.id && r.project == project.id() && r.revision == revision => {}
            RuleResult::PinConflictCheck(r) if rule.id == super::PIN_CONFLICT.id && r.project == project.id() && r.revision == revision => {}
            _ => return Err("ERC worker returned an unexpected rule or snapshot".into()),
        }
        rules.push(RuleRun { rule: rule.id, title: rule.title, total_findings: result.total_findings(), truncated: result.truncated(), result });
    }
    Ok(report(project, revision, rules))
}
