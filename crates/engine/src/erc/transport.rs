//! Same-build, disposable browser worker protocol. Never run a rule while preparing its input.
use super::{
    Project, RULES, Report, RuleResult, Severities, Severity, capacitor_polarity, report, screen_for, voltage_rating,
    waivers::{StaleWaiver, Waived},
};
use crate::persistence::{DocumentsEncoder, PackedEncoder, decode_erc_snapshot};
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
        super::multiple_net_names::RULE_ID,
        super::multiple_net_names::RESOLUTION_RULE,
        super::missing_pull::RULE_ID,
        super::SINGLE_PIN_NET.id,
        super::PASSIVE_ONLY_NET.id,
        super::label_names::CASE_ONLY,
        super::label_names::LOCAL_GLOBAL,
        super::label_names::LONE_GLOBAL,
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

pub(super) fn polarity_reason<'de, D: Deserializer<'de>>(de: D) -> Result<Label, D::Error> {
    let reason = String::deserialize(de)?;
    capacitor_polarity::REASONS.iter().copied().find(|text| *text == reason).ok_or_else(|| serde::de::Error::custom("unknown polarity reason"))
}

/// Per-component electrical inputs extracted before browser transport strips package definitions.
#[derive(Serialize, Deserialize)]
enum WorkerInput {
    DisplayValue(u64, String),
    Rating(u64, voltage_rating::Input),
    Polarity(u64, capacitor_polarity::Input),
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
        schematic_directives: Arc::default(),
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

    pub(super) fn step(&mut self, revision: u64, strict: bool, severities: Severities) -> Result<Option<String>, String> {
        match self {
            Self::Projecting { source, input, cursor, payload } => {
                use std::ops::Bound::{Excluded, Unbounded};
                let project = Arc::make_mut(input);
                for _ in 0..64 {
                    if let Some((&id, component)) = source.components.range((Excluded(*cursor), Unbounded)).next() {
                        // JSON lines cannot contain literal newlines, even in field names.
                        if let Some(rating) = voltage_rating::input(source, component) {
                            payload.push_str(&serde_json::to_string(&WorkerInput::Rating(id, rating)).map_err(|e| e.to_string())?);
                            payload.push('\n');
                        }
                        if let Some(polarity) = capacitor_polarity::input(component) {
                            payload.push_str(&serde_json::to_string(&WorkerInput::Polarity(id, polarity)).map_err(|e| e.to_string())?);
                            payload.push('\n');
                        }
                        // ${R1:VALUE} reads the displayed quantity, but a power marker's own
                        // net name reads the stored value. Preserve both without the selection.
                        if let std::borrow::Cow::Owned(value) = component.display_value() {
                            payload.push_str(&serde_json::to_string(&WorkerInput::DisplayValue(id, value)).map_err(|e| e.to_string())?);
                            payload.push('\n');
                        }
                        let part = crate::PartInstance {
                            definition: component.definition.clone(),
                            ordinal: id,
                            reference_number: component.reference_number,
                            reference: component.reference.clone(),
                            value: component.value.clone(),
                            projected_display_value: None,
                            designator_locked: component.designator_locked,
                            metadata: component.metadata.clone(),
                            simulation_source: None,
                            part: None,
                            no_connects: component.no_connects.clone(),
                            alternates: Vec::new(),
                            bom_parts: Vec::new(),
                        };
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
                payload.push_str(&format!("{id}:{revision}:{}:{}:", u8::from(strict), severities.lone_global_label.label().unwrap_or("ignore")));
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
    strict: bool,
    severities: Severities,
    // Error totals include truncated rows and are deliberately absent from public report JSON.
    results: Vec<(RuleResult, usize)>,
    waived: Vec<Waived>,
    waived_truncated: bool,
    stale_waivers: Vec<StaleWaiver>,
}

fn bind_inputs<T>(project: &Project, inputs: Vec<(u64, T)>) -> Result<Vec<(&crate::PartInstance, T)>, String> {
    inputs.into_iter().map(|(id, input)| Ok((project.components.get(&id).ok_or("Unknown ERC component")?, input))).collect()
}

/// Worker entry point. Decoding, connectivity reconstruction and all evaluators run in isolation.
pub fn execute_worker(request: &str, progress: &mut dyn FnMut(usize)) -> Result<String, String> {
    let (inputs, request) = request.rsplit_once('\n').unwrap_or(("", request));
    let mut fields = request.splitn(5, ':');
    let request = Uuid::parse_str(fields.next().unwrap_or_default()).map_err(|e| e.to_string())?;
    let revision = fields.next().ok_or("Missing ERC revision")?.parse::<u64>().map_err(|e| e.to_string())?;
    let strict = match fields.next().ok_or("Missing ERC strict flag")? {
        "0" => false,
        "1" => true,
        _ => return Err("Invalid ERC strict flag".into()),
    };
    let severities = Severities {
        lone_global_label: Severity::parse(fields.next().ok_or("Missing ERC severities")?).ok_or("Invalid ERC lone_global_label severity")?,
    };
    let bytes = STANDARD.decode(fields.next().ok_or("Missing ERC snapshot")?).map_err(|e| e.to_string())?;
    let (mut values, mut ratings, mut polarities) = (Vec::new(), Vec::new(), Vec::new());
    for line in inputs.lines() {
        match serde_json::from_str::<WorkerInput>(line).map_err(|e| e.to_string())? {
            WorkerInput::DisplayValue(id, value) => values.push((id, value)),
            WorkerInput::Rating(id, input) => ratings.push((id, input)),
            WorkerInput::Polarity(id, input) => polarities.push((id, input)),
        }
    }
    let project = decode_erc_snapshot(&bytes, values)?;
    let mut ratings = bind_inputs(&project, ratings)?;
    let mut polarities = bind_inputs(&project, polarities)?;
    let mut screen = screen_for(&project, strict, &severities);
    let mut rules = Vec::with_capacity(RULES.len());
    for rule in RULES {
        let run = if rule.id == super::VOLTAGE_RATING.id {
            let ratings = voltage_rating::screen_parts(&project, revision, &mut screen, ratings.drain(..));
            super::entry(rule, RuleResult::VoltageRating(ratings))
        } else if rule.id == super::CAPACITOR_POLARITY.id {
            let polarity = capacitor_polarity::screen_parts(&project, revision, &mut screen, polarities.drain(..));
            super::entry(rule, RuleResult::CapacitorPolarity(polarity))
        } else {
            super::rule_run(rule, &project, revision, strict, &severities, &mut screen)
        };
        rules.push(run);
        progress(rules.len());
    }
    // Apply the shared frame budget before transferring any detail to the UI.
    let fitted = report(&project, revision, strict, severities, rules, screen);
    let results = fitted
        .rules
        .into_iter()
        .map(|run| {
            let errors = run.result.total_errors();
            (run.result, errors)
        })
        .collect();
    let Report { waived, waived_truncated, stale_waivers, .. } = fitted;
    serde_json::to_string(&Response {
        request,
        project: project.id(),
        revision,
        strict,
        severities,
        results,
        waived,
        waived_truncated,
        stale_waivers,
    })
    .map_err(|e| e.to_string())
}

pub(super) fn decode(response: &str, id: Uuid, project: &Project, revision: u64, strict: bool, severities: Severities) -> Result<Report, String> {
    let reply: Response = serde_json::from_str(response).map_err(|e| e.to_string())?;
    if reply.request != id
        || reply.project != project.id()
        || reply.revision != revision
        || reply.strict != strict
        || reply.severities != severities
        || reply.results.len() != RULES.len()
    {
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
            RuleResult::MultipleNetNamesCheck(r)
                if rule.id == super::MULTIPLE_NET_NAMES.id && r.project == project.id() && r.revision == revision =>
            {
                r.total_errors = errors
            }
            RuleResult::MissingPullCheck(r) if rule.id == super::MISSING_PULL.id && r.project == project.id() && r.revision == revision => {}
            RuleResult::SinglePinNetCheck(r) if rule.id == super::SINGLE_PIN_NET.id && r.project == project.id() && r.revision == revision => {}
            RuleResult::PassiveOnlyNetCheck(r) if rule.id == super::PASSIVE_ONLY_NET.id && r.project == project.id() && r.revision == revision => {}
            RuleResult::LabelNames(r) if rule.id == super::LABEL_NAMES.id && r.total_errors == errors => {}
            _ => return Err("ERC worker returned an unexpected rule or snapshot".into()),
        }
        rules.push(super::entry(rule, result));
    }
    let total_findings = rules.iter().map(|run| run.total_findings).sum();
    let Response { waived, waived_truncated, stale_waivers, .. } = reply;
    Ok(Report { project: project.id(), revision, strict, severities, rules, total_findings, waived, waived_truncated, stale_waivers })
}
