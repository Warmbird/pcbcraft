//! Same-build, disposable browser worker protocol. Never run a rule while preparing its input.
use super::{
    Project, RULES, Report, RuleResult, Screen, capacitor_polarity, report, voltage_rating,
    waivers::{StaleWaiver, Waived},
};
use crate::library::parts::CapacitorPolarity;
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
        voltage_rating::VOLTAGE_RATING_EXCEEDED,
        capacitor_polarity::RULE_ID,
        "unknown terminal roles",
        "missing or ambiguous terminal roles",
        "unconnected terminal",
        "ambiguous terminal connectivity",
        "unresolved net registry",
        "missing persistent net or DC declaration",
        "circular voltage references",
        "ambiguous voltage declaration",
        "voltage outside the exact comparison range",
        "peak AC does not establish DC polarity",
        "missing DC voltage or no common reference",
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

/// Build only the schematic input to the shared codecs. In particular, never follow a
/// manufacturer/package selection into footprint definitions or embedded asset bytes.
/// Retain the electrical owner and the immutable identity records (including historical
/// anchors and voltage declarations), but not physical geometry or pair constraints.
fn schematic(source: &Project) -> Project {
    let mut board = crate::Board::schematic_only();
    board.ownership = source.board.ownership.clone();
    Project {
        id: source.id,
        name: source.name.clone(),
        numeric_id_high_water: source.numeric_id_high_water,
        sheets: source.sheets.clone(),
        sheet_index: 0,
        components: Arc::default(),
        pin_functions: source.pin_functions.clone(),
        decoupling: Arc::default(),
        rating_rules: Arc::default(),
        erc_waivers: source.erc_waivers.clone(),
        units: source.units.clone(),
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
        layout: source.layout.clone(),
        circuit_use: source.circuit_use,
        net_registry: Arc::new(crate::nets::Registry { records: source.net_registry.records.clone(), ..Default::default() }),
        net_records_proof: Default::default(),
        net_classes: source.net_classes.clone(),
        design_rules: Arc::default(),
        parameters: source.parameters.clone(),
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
    }
}

/// Reuse split-sheet and bus formats without packaging the source project.
pub(super) enum Capture {
    Projecting { source: Arc<Project>, input: Arc<Project>, cursor: u64, payload: String },
    Documents(Box<DocumentsEncoder>, String),
    Packing(Box<PackedEncoder>, String),
    Encoding { id: Uuid, bytes: Vec<u8>, offset: usize, payload: String },
    Sent(Uuid),
}

impl Capture {
    pub(super) fn new(snapshot: Arc<Project>) -> Self {
        Self::Projecting { input: Arc::new(schematic(&snapshot)), source: snapshot, cursor: 0, payload: "erc:".into() }
    }

    pub(super) fn step(&mut self, revision: u64) -> Result<Option<String>, String> {
        match self {
            Self::Projecting { source, input, cursor, payload } => {
                use std::ops::Bound::{Excluded, Unbounded};
                let project = Arc::make_mut(input);
                for _ in 0..64 {
                    if let Some((&id, component)) = source.components.range((Excluded(*cursor), Unbounded)).next() {
                        // JSON lines cannot contain literal newlines, even in field names.
                        let rating = voltage_rating::input(source, component);
                        let polarity = capacitor_polarity::declared(component);
                        if rating.is_some() || polarity.is_some() {
                            payload.push_str(&serde_json::to_string(&(id, rating, polarity)).map_err(|e| e.to_string())?);
                            payload.push('\n');
                        }
                        let part = crate::PartInstance { part: None, simulation_source: None, alternates: Vec::new(), ..component.clone() };
                        Arc::make_mut(&mut project.components).insert(id, part);
                        *cursor = id;
                    } else {
                        *self = Self::Documents(Box::new(DocumentsEncoder::for_erc_worker(input.clone())), std::mem::take(payload));
                        break;
                    }
                }
                Ok(None)
            }
            Self::Documents(encoder, payload) => {
                if let Some(docs) = encoder.step(1)? {
                    *self = Self::Packing(Box::new(PackedEncoder::new(docs)?), std::mem::take(payload));
                }
                Ok(None)
            }
            Self::Packing(encoder, payload) => {
                let Some(bytes) = encoder.step()? else { return Ok(None) };
                let id = crate::fresh_id().map_err(|e| e.to_string())?;
                let mut payload = std::mem::take(payload);
                payload.push_str(&format!("{id}:{revision}:"));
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
    waived: Vec<Waived>,
    waived_truncated: bool,
    stale_waivers: Vec<StaleWaiver>,
}

/// Worker entry point. Decoding, connectivity reconstruction and all evaluators run in isolation.
pub fn execute_worker(request: &str, progress: &mut dyn FnMut(usize)) -> Result<String, String> {
    let (selections, request) = request.rsplit_once('\n').unwrap_or(("", request));
    let mut fields = request.splitn(3, ':');
    let request = Uuid::parse_str(fields.next().unwrap_or_default()).map_err(|e| e.to_string())?;
    let revision = fields.next().ok_or("Missing ERC revision")?.parse::<u64>().map_err(|e| e.to_string())?;
    let bytes = STANDARD.decode(fields.next().ok_or("Missing ERC snapshot")?).map_err(|e| e.to_string())?;
    let project = decode_packed(&bytes)?.project;
    let mut parts = Vec::new();
    let mut polarities = std::collections::BTreeMap::new();
    for line in selections.lines() {
        let (id, rating, polarity): (u64, Option<voltage_rating::Input>, Option<CapacitorPolarity>) =
            serde_json::from_str(line).map_err(|e| e.to_string())?;
        let part = project.components.get(&id).ok_or("Unknown selected component")?;
        parts.extend(rating.map(|rating| (part, rating)));
        polarities.extend(polarity.map(|polarity| (part.ordinal, polarity)));
    }
    let mut screen = Screen::new(project.erc_waivers());
    let mut rules = Vec::with_capacity(RULES.len());
    for rule in RULES {
        let run = if rule.id == super::VOLTAGE_RATING.id {
            let ratings = voltage_rating::screen_parts(&project, revision, &mut screen, parts.drain(..));
            super::entry(rule, RuleResult::VoltageRating(ratings))
        } else if rule.id == super::CAPACITOR_POLARITY.id {
            let declared = |part: &crate::PartInstance| polarities.get(&part.ordinal);
            super::entry(rule, capacitor_polarity::evaluate_declared(&project, revision, &mut screen, declared))
        } else {
            super::rule_run(rule, &project, revision, &mut screen)
        };
        rules.push(run);
        progress(rules.len());
    }
    // Apply the shared frame budget before transferring any detail to the UI.
    let fitted = report(&project, revision, rules, screen);
    let results = fitted
        .rules
        .into_iter()
        .map(|run| {
            let errors = run.result.total_errors();
            (run.result, errors)
        })
        .collect();
    let Report { waived, waived_truncated, stale_waivers, .. } = fitted;
    serde_json::to_string(&Response { request, project: project.id(), revision, results, waived, waived_truncated, stale_waivers })
        .map_err(|e| e.to_string())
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
            RuleResult::VoltageRating(r) if rule.id == super::VOLTAGE_RATING.id && r.project == project.id() && r.revision == revision => {
                r.total_errors = errors
            }
            RuleResult::CapacitorPolarity(r) if rule.id == super::CAPACITOR_POLARITY.id && r.project == project.id() && r.revision == revision => {}
            _ => return Err("ERC worker returned an unexpected rule or snapshot".into()),
        }
        rules.push(super::entry(rule, result));
    }
    let total_findings = rules.iter().map(|run| run.total_findings).sum();
    let Response { waived, waived_truncated, stale_waivers, .. } = reply;
    Ok(Report { project: project.id(), revision, rules, total_findings, waived, waived_truncated, stale_waivers })
}
