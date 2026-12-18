//! Power and ground net checks and explicit external power source declarations.
//!
//! Supply identity comes only from the electrical role each library definition declares (respecting
//! any selected alternate pin function) and from explicit authored external-source declarations: a
//! `power_in` pin consumes a supply, a `power_out` pin provides one, an ordinary power symbol (a
//! definition with an explicit power behavior, named by its component's Value) labels the global
//! rail without supplying it, and an explicit external-source declaration on a persistent net or a
//! logical component pin (such as a passive connector pin) marks that rail externally supplied
//! with a recorded reason. Symbol drawings and display names are never read.
//!
//! `power_input_not_driven` checks every connected net that carries at least one `power_in` pin:
//! when it has neither a `power_out` pin nor an active external-source declaration, it produces
//! one warning naming the rail, listing its `power_in` pins for navigation, and explaining that
//! an externally powered rail can be cleared with an explicit external-supply marker. A power
//! symbol's own terminal is excluded from consumers so a bare power symbol on a passive net does
//! not self-flag, does not mark the net supplied, and cannot host an external-source declaration.
//! Pins that are on no wired or named net (including bare version-7 stacked pins) are left to the
//! no-connect rule.
//!
//! `shorted_supplies` reports distinct sheet-resolved power-symbol names joined on one net. A
//! declared driver or external source does not make that connection safe.
//!
//! Each net is aggregated once, deduplicating logical terminals drawn on several units of one
//! part, so the work grows with the number of placed pins, not with pin pairs.

use crate::no_connect::Appearance;
use crate::schematic::ElectricalType;
use crate::schematic::wiring::{PinNumber, parse_id};
use crate::{CommandError, Project, Session};
use serde::{Deserialize, Serialize, de};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;
use uuid::Uuid;

/// Stable rule identity in the shared ERC registry.
pub const RULE_ID: &str = "power_nets";
/// Declare, update or remove an explicit external power source on a persistent net or logical pin.
pub const SET_EXTERNAL_SOURCE: &str = "schematic.set_external_power_source";
/// Maximum number of detailed findings retained in one report.
pub const MAX_FINDINGS: usize = 256;
/// Maximum number of pins retained in one finding's `members` list.
pub const MAX_FINDING_MEMBERS: usize = 64;
/// Maximum number of external power source declarations stored on one project and listed in a report.
pub const MAX_EXTERNAL_SOURCES: usize = 256;
/// Maximum character length of an external power source reason.
pub const MAX_REASON_LEN: usize = 200;

/// Leading or trailing characters rejected in authored reason text.
fn is_edge_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

/// Check that a reason is trimmed, nonempty, single-line and bounded.
pub(crate) fn valid_reason(text: &str) -> bool {
    !text.is_empty() && text.trim_matches(is_edge_whitespace) == text && text.chars().count() <= MAX_REASON_LEN && !text.chars().any(char::is_control)
}

/// Where an explicit external-supply declaration is attached: a persistent electrical net or a
/// logical component pin (such as a passive connector pin). It is authored project metadata,
/// never a fake part.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExternalSourceTarget {
    /// A persistent net UUID from the project's net registry.
    Net { net: Uuid },
    /// A logical component terminal (`component-N`, pin token), such as a connector pin.
    Pin { part: String, terminal: String },
}

impl ExternalSourceTarget {
    /// Validate target syntax without resolving against live project state.
    pub fn validate_form(&self) -> Result<(), &'static str> {
        match self {
            Self::Net { net } if !net.is_nil() => Ok(()),
            Self::Net { .. } => Err("External power source net UUID must not be nil."),
            Self::Pin { part, terminal } if parse_id(part, "component-").is_some() && PinNumber::new(terminal).is_some() => Ok(()),
            Self::Pin { .. } => Err("External power source pin target must identify a logical {part, terminal}."),
        }
    }

    /// Decode a canonical target object, rejecting positional arrays, extra fields and bad tokens.
    pub fn parse(value: &Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let target: Self = serde_json::from_value(value.clone()).ok()?;
        target.validate_form().ok()?;
        Some(target)
    }

    /// Stable machine key suffix for this target, independent of report ordering.
    fn key(&self) -> String {
        match self {
            Self::Net { net } => format!("{RULE_ID}/external_source/net/{net}"),
            Self::Pin { part, terminal } => format!("{RULE_ID}/external_source/terminal/{part}/{terminal}"),
        }
    }
}

/// One stored external power source declaration pairing its target and authored reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalPowerSource {
    #[serde(deserialize_with = "keyed_target")]
    pub target: ExternalSourceTarget,
    pub reason: String,
}

/// Reject positional JSON arrays when decoding structured records from storage.
struct Keyed<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Keyed<T> {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Object<T> {
            type Value = Keyed<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(Keyed)
            }
        }
        deserializer.deserialize_map(Object(PhantomData))
    }
}

/// Decode one target strictly from a JSON object with named fields.
fn keyed_target<'de, D: de::Deserializer<'de>>(deserializer: D) -> Result<ExternalSourceTarget, D::Error> {
    Keyed::<ExternalSourceTarget>::deserialize(deserializer).map(|Keyed(target)| target)
}

/// Decode the optional `external_power_sources` array in `project.json`. Explicit null and
/// positional arrays are refused.
pub(crate) fn stored_external_sources<'de, D: de::Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<ExternalPowerSource>>, D::Error> {
    Vec::<Keyed<ExternalPowerSource>>::deserialize(deserializer).map(|records| Some(records.into_iter().map(|Keyed(record)| record).collect()))
}

/// Validate and index stored external power source declarations. Preserves authored intent even
/// if the referenced net or part was later edited or removed; ERC reports unresolved targets
/// explicitly without marking any rail supplied.
pub(crate) fn read_external_sources(records: Vec<ExternalPowerSource>) -> Result<BTreeMap<ExternalSourceTarget, String>, String> {
    if records.is_empty() || records.len() > MAX_EXTERNAL_SOURCES {
        return Err(format!("external_power_sources must be a nonempty array of at most {MAX_EXTERNAL_SOURCES} records."));
    }
    let mut map = BTreeMap::new();
    for record in records {
        record.target.validate_form()?;
        if !valid_reason(&record.reason) {
            return Err(format!("External power source reason must be trimmed single-line text of 1 to {MAX_REASON_LEN} characters."));
        }
        if map.insert(record.target, record.reason).is_some() {
            return Err("Duplicate external power source target.".into());
        }
    }
    Ok(map)
}

/// Validate in-memory external power source declarations before writing `project.json`.
pub(crate) fn validate_external_sources(sources: &BTreeMap<ExternalSourceTarget, String>) -> Result<(), String> {
    if sources.len() > MAX_EXTERNAL_SOURCES {
        return Err(format!("External power source declaration limit ({MAX_EXTERNAL_SOURCES}) reached."));
    }
    for (target, reason) in sources {
        target.validate_form()?;
        if !valid_reason(reason) {
            return Err(format!("External power source reason must be trimmed single-line text of 1 to {MAX_REASON_LEN} characters."));
        }
    }
    Ok(())
}

/// What a power-net finding reports. Later power checks add kinds here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A net with `power_in` pins and nothing that supplies it.
    PowerInputNotDriven,
    /// A net joining power symbols with distinct declared supply names.
    ShortedSupplies,
}

impl Kind {
    /// Stable machine name used in finding keys.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PowerInputNotDriven => "power_input_not_driven",
            Self::ShortedSupplies => "shorted_supplies",
        }
    }
}

/// How serious a power-net finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// An electrical mistake: the design will not work as drawn.
    Error,
    /// Something to review.
    Warning,
}

/// One logical component pin named by a finding, with every place it is drawn.
#[derive(Clone, Debug, Serialize)]
pub struct Member {
    pub part: String,
    pub reference: String,
    pub terminal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The global supply declared by a power symbol, absent on ordinary pins.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supply: Option<String>,
    pub appearances: Vec<Appearance>,
}

/// One power-net finding on one electrical net.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    /// Stable key from the rule, the kind and the net's persistent identity (or, without one,
    /// its first logical pin); never from report order.
    pub key: String,
    pub rule: &'static str,
    pub kind: Kind,
    pub severity: Severity,
    /// Persistent net UUID when the net registry assigns one; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_id: Option<Uuid>,
    /// Net display name, as the Net Inspector and netlist show it.
    pub net: String,
    /// Human-readable explanation naming the rail and how to resolve the finding.
    pub message: String,
    /// Sorted distinct supply names for a short.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// Exact number of pins this finding names.
    pub total_members: usize,
    /// Whether `members` is a bounded prefix of those pins.
    pub members_truncated: bool,
    /// The pins this finding names, in logical pin order, capped at [`MAX_FINDING_MEMBERS`].
    pub members: Vec<Member>,
}

/// One declared external power source listed in the power-net report.
#[derive(Clone, Debug, Serialize)]
pub struct ExternalSourceEntry {
    /// Stable key from the rule and target identity; never from report order.
    pub key: String,
    /// Stored target (persistent net UUID or logical component pin).
    pub target: ExternalSourceTarget,
    /// User-authored reason explaining why this rail is externally powered.
    pub reason: String,
    /// Whether the target currently resolves to a connected electrical net and supplies it.
    pub active: bool,
    /// Persistent net UUID when known (target UUID for net declarations, or connected net UUID
    /// for active pin declarations when promoted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_id: Option<Uuid>,
    /// Display name of the supplied net, when active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<String>,
    /// Component reference for a pin target, when the component exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Effective pin name for a pin target, when the pin exists and has a name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin_name: Option<String>,
    /// Navigable appearances of the declared pin or supplied net, capped at [`MAX_FINDING_MEMBERS`].
    pub appearances: Vec<Appearance>,
}

/// Bounded power-net report for one project snapshot.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    /// Detailed findings, ordered by each net's first logical pin, capped at [`MAX_FINDINGS`].
    pub findings: Vec<Finding>,
    /// Exact total number of findings, including those beyond the detailed list.
    pub total_findings: usize,
    /// Exact number of error-severity findings.
    pub error_count: usize,
    /// Exact number of warning-severity findings.
    pub warning_count: usize,
    /// Number of nets that carry at least one consuming `power_in` pin or power symbol.
    pub nets_checked: usize,
    /// Declared external power sources, in canonical target order, capped at [`MAX_EXTERNAL_SOURCES`].
    pub external_sources: Vec<ExternalSourceEntry>,
    /// Exact total number of declared external power sources on this project.
    pub total_external_sources: usize,
    /// Whether any detailed list omits counted findings, members or external sources.
    pub truncated: bool,
}

/// A logical terminal: the component's ordinal and the pin's index in its definition.
type PinKey = (u64, usize);

/// Group appearances by logical pin and resolved supply (absent on ordinary inputs).
type PowerPins = BTreeMap<(PinKey, Option<String>), Vec<Appearance>>;

/// What one net carries, as far as the power checks need to know.
#[derive(Default)]
struct NetPower {
    /// Consuming `power_in` pins (power symbol terminals excluded), with their appearances.
    inputs: PowerPins,
    /// Logical power-symbol pins, separately from their distinct global rail names.
    symbols: PowerPins,
    names: BTreeSet<String>,
    /// Whether a `power_out` pin or an active external power source supplies the net.
    supplied: bool,
    /// The net's first logical pin of any kind, which anchors a key without a net identity.
    first: Option<PinKey>,
    /// Deterministic navigable anchor on this net: prefers non-power-symbol pins, then lowest `PinKey`.
    anchor: Option<(bool, PinKey, Appearance)>,
}

/// Scan accumulator for one pin-targeted external power source declaration.
#[derive(Default)]
struct PinSourceResolution {
    net_index: Option<usize>,
    appearances: Vec<Appearance>,
}

impl Project {
    /// Keep deleted connector identities reserved while a declaration still references them.
    pub(crate) fn highest_external_source_component(&self) -> u64 {
        self.external_power_sources()
            .keys()
            .filter_map(|target| match target {
                ExternalSourceTarget::Pin { part, .. } => parse_id(part, "component-"),
                ExternalSourceTarget::Net { .. } => None,
            })
            .max()
            .unwrap_or(0)
    }

    /// Evaluate the power and ground net checks on every connected electrical net. Read-only:
    /// changes no project data, history or revision.
    pub fn check_power_nets(&self, revision: u64) -> Report {
        let electrical = self.borrowed_electrical_connectivity();
        let wired_nets = self.wired_nets(electrical);
        let net_ids = self.persistent_net_ids().unwrap_or_default();
        let mut net_id_to_index: BTreeMap<Uuid, usize> = BTreeMap::new();
        for (net_index, maybe_id) in net_ids.iter().enumerate() {
            if let Some(id) = maybe_id
                && (wired_nets.contains(&net_index) || !electrical.net_names(net_index).is_empty())
            {
                net_id_to_index.entry(*id).or_insert(net_index);
            }
        }

        // Pre-index only pin-targeted external source declarations (at most MAX_EXTERNAL_SOURCES)
        // so the single symbol pass stays O(P log K) with no per-declaration full-schematic scans.
        let mut declared_pins: BTreeMap<(u64, &str), usize> = BTreeMap::new();
        let mut pin_resolutions: Vec<PinSourceResolution> = Vec::new();
        for target in self.external_power_sources().keys() {
            if let ExternalSourceTarget::Pin { part, terminal } = target
                && let Some(ordinal) = parse_id(part, "component-")
            {
                let slot = pin_resolutions.len();
                pin_resolutions.push(PinSourceResolution::default());
                declared_pins.insert((ordinal, terminal.as_str()), slot);
            }
        }

        let mut nets: BTreeMap<usize, NetPower> = BTreeMap::new();

        for sheet in self.sheets() {
            let Some(view) = self.for_sheet(sheet.target) else {
                continue;
            };
            for symbol in view.symbols() {
                let Some(part) = self.components.get(&symbol.component) else {
                    continue;
                };
                let power_terminal = part.definition.power_terminal();
                for (terminal, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
                    let is_power_symbol = power_terminal == Some(terminal.number());
                    let pin_index = part.definition.pin_index(terminal.number());
                    let pin = pin_index.and_then(|idx| part.definition.pins().get(idx));
                    let effective_type = pin.map(|pin| self.effective_pin(part, pin).1);
                    let connected_net = electrical
                        .net_index_for(terminal)
                        .filter(|net_index| wired_nets.contains(net_index) || !electrical.net_names(*net_index).is_empty());

                    if let Some(&slot) = declared_pins.get(&(symbol.component, terminal.number()))
                        && let Some(res) = pin_resolutions.get_mut(slot)
                    {
                        if res.appearances.len() < MAX_FINDING_MEMBERS {
                            res.appearances.push(Appearance { sheet: sheet.target, symbol: symbol.id(), at });
                        }
                        if !is_power_symbol
                            && effective_type.is_some_and(|kind| kind != ElectricalType::NoConnect)
                            && let Some(net_index) = connected_net
                        {
                            res.net_index = Some(res.net_index.map_or(net_index, |prev| prev.min(net_index)));
                        }
                    }

                    let Some(net_index) = connected_net else {
                        continue;
                    };
                    let (Some(pin_index), Some(electrical_type)) = (pin_index, effective_type) else {
                        continue;
                    };
                    let key = (symbol.component, pin_index);
                    let net = nets.entry(net_index).or_default();
                    net.first = Some(net.first.map_or(key, |first| first.min(key)));
                    let candidate = (is_power_symbol, key);
                    if net.anchor.as_ref().is_none_or(|(prev_power, prev_key, _)| candidate < (*prev_power, *prev_key)) {
                        net.anchor = Some((is_power_symbol, key, Appearance { sheet: sheet.target, symbol: symbol.id(), at }));
                    }
                    // Ordinary power symbols label a rail without supplying it; exclude the power
                    // symbol's own terminal from consumers so a passive net does not self-flag.
                    if is_power_symbol {
                        let supply = view.resolved_net_name(part.value()).into_owned();
                        net.names.insert(supply.clone());
                        net.symbols.entry((key, Some(supply))).or_default().push(Appearance { sheet: sheet.target, symbol: symbol.id(), at });
                        continue;
                    }
                    match electrical_type {
                        ElectricalType::PowerOut => net.supplied = true,
                        ElectricalType::PowerIn => {
                            net.inputs.entry((key, None)).or_default().push(Appearance { sheet: sheet.target, symbol: symbol.id(), at });
                        }
                        _ => {}
                    }
                }
            }
        }

        // Resolve all declared external power sources, mark active rails supplied, and build
        // deterministic report entries in canonical target order.
        let total_external_sources = self.external_power_sources().len();
        let mut external_sources = Vec::with_capacity(total_external_sources.min(MAX_EXTERNAL_SOURCES));
        for (target, reason) in self.external_power_sources() {
            let entry = match target {
                ExternalSourceTarget::Net { net } => {
                    let resolved = self
                        .net_registry
                        .record(*net)
                        .filter(|record| matches!(record.state, crate::nets::State::Active {}))
                        .and_then(|_| net_id_to_index.get(net).copied());
                    let (active, net_name, appearances) = if let Some(net_index) = resolved {
                        let slot = nets.entry(net_index).or_default();
                        slot.supplied = true;
                        let appearances = slot.anchor.as_ref().map(|(_, _, at)| vec![at.clone()]).unwrap_or_default();
                        (true, Some(electrical.net_name(net_index)), appearances)
                    } else {
                        (false, None, Vec::new())
                    };
                    ExternalSourceEntry {
                        key: target.key(),
                        target: target.clone(),
                        reason: reason.clone(),
                        active,
                        net_id: Some(*net),
                        net: net_name,
                        reference: None,
                        pin_name: None,
                        appearances,
                    }
                }
                ExternalSourceTarget::Pin { part, terminal } => {
                    let ordinal = parse_id(part, "component-");
                    let component = ordinal.and_then(|id| self.components.get(&id));
                    let reference = component.map(|part| part.reference().to_owned());
                    let pin_name = component.and_then(|part| {
                        let pin = part.definition.pins().iter().find(|pin| pin.number == *terminal)?;
                        self.effective_pin(part, pin).0.map(str::to_owned)
                    });
                    let resolution =
                        ordinal.and_then(|id| declared_pins.get(&(id, terminal.as_str())).copied()).and_then(|slot| pin_resolutions.get(slot));
                    let appearances = resolution.map_or_else(Vec::new, |res| res.appearances.clone());
                    let (active, net_id, net_name) = if let Some(net_index) = resolution.and_then(|res| res.net_index) {
                        nets.entry(net_index).or_default().supplied = true;
                        (true, net_ids.get(net_index).copied().flatten(), Some(electrical.net_name(net_index)))
                    } else {
                        (false, None, None)
                    };
                    ExternalSourceEntry {
                        key: target.key(),
                        target: target.clone(),
                        reason: reason.clone(),
                        active,
                        net_id,
                        net: net_name,
                        reference,
                        pin_name,
                        appearances,
                    }
                }
            };
            if external_sources.len() < MAX_EXTERNAL_SOURCES {
                external_sources.push(entry);
            }
        }

        let mut report = Report {
            project: self.id(),
            revision,
            findings: Vec::new(),
            total_findings: 0,
            error_count: 0,
            warning_count: 0,
            nets_checked: 0,
            external_sources,
            total_external_sources,
            truncated: false,
        };
        let mut ordered = nets.into_iter().filter(|(_, net)| !net.inputs.is_empty() || !net.symbols.is_empty()).collect::<Vec<_>>();
        ordered.sort_by_key(|(_, net)| net.first);
        for (net_index, net) in ordered {
            report.nets_checked += 1;
            let shorted = net.names.len() > 1;
            let undriven = !net.inputs.is_empty() && !net.supplied;
            report.error_count += usize::from(shorted);
            report.warning_count += usize::from(undriven);
            report.total_findings += usize::from(shorted) + usize::from(undriven);
            if !(shorted || undriven) || report.findings.len() >= MAX_FINDINGS {
                continue;
            }
            let net_id = net_ids.get(net_index).copied().flatten();
            let scope_key = match (net_id, net.first) {
                (Some(id), _) => format!("net/{id}"),
                (None, Some((component, pin_index))) => {
                    let terminal =
                        self.components.get(&component).and_then(|part| part.definition.pins().get(pin_index)).map_or("", |pin| pin.number.as_str());
                    format!("terminal/component-{component}/{terminal}")
                }
                (None, None) => format!("net-index/{net_index}"),
            };
            let net_name = electrical.net_name(net_index);
            let mut emit = |kind: Kind, severity, pins: PowerPins, names, message| {
                let total_members = pins.len();
                let members = pins
                    .into_iter()
                    .take(MAX_FINDING_MEMBERS)
                    .filter_map(|((key, supply), appearances)| self.power_member(key, supply, appearances))
                    .collect::<Vec<_>>();
                report.findings.push(Finding {
                    key: format!("{RULE_ID}/{}/{scope_key}", kind.as_str()),
                    rule: RULE_ID,
                    kind,
                    severity,
                    net_id,
                    net: net_name.clone(),
                    message,
                    names,
                    total_members,
                    members_truncated: total_members > members.len(),
                    members,
                });
            };
            if shorted {
                let names = net.names.into_iter().collect::<Vec<_>>();
                let message = format!("Power rail {net_name} shorts distinct supplies: {}. Separate the rails.", names.join(", "));
                emit(Kind::ShortedSupplies, Severity::Error, net.symbols, names, message);
            }
            if undriven && report.total_findings <= MAX_FINDINGS {
                let message = format!(
                    "Power rail {net_name} has power_in pins with no power_out source. Connect a power_out pin or add an explicit external-supply marker if it is powered externally."
                );
                emit(Kind::PowerInputNotDriven, Severity::Warning, net.inputs, Vec::new(), message);
            }
        }
        report.truncated = report.total_findings > report.findings.len()
            || report.total_external_sources > report.external_sources.len()
            || report.findings.iter().any(|finding| finding.members_truncated);
        report
    }

    /// Name one logical component pin and every place it is drawn, using its effective pin name.
    fn power_member(&self, (component, pin_index): PinKey, supply: Option<String>, appearances: Vec<Appearance>) -> Option<Member> {
        let part = self.components.get(&component)?;
        let pin = part.definition.pins().get(pin_index)?;
        let (name, _) = self.effective_pin(part, pin);
        Some(Member {
            part: part.id(),
            reference: part.reference().to_owned(),
            terminal: pin.number.clone(),
            name: name.map(str::to_owned),
            supply,
            appearances,
        })
    }
}

impl Session {
    /// Declare, update or remove one explicit external power source at the expected revision.
    /// An unchanged declaration or removing an absent declaration is a no-op; stale declarations
    /// whose net or part was later removed can always be cleared.
    pub(crate) fn set_external_power_source(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let target = ExternalSourceTarget::parse(&params["target"]).ok_or_else(|| {
            CommandError::InvalidParams(
                "Expected a net {\"kind\":\"net\",\"net\":UUID} or pin {\"kind\":\"pin\",\"part\",\"terminal\"} target.".into(),
            )
        })?;
        let reason = if params["reason"].is_null() {
            None
        } else {
            let text = params["reason"].as_str().filter(|s| valid_reason(s)).ok_or_else(|| {
                CommandError::InvalidParams(format!("reason must be trimmed single-line text of 1 to {MAX_REASON_LEN} characters, or null."))
            })?;
            Some(text.to_owned())
        };
        let original = self.open_project()?;
        let existing = original.external_power_sources().get(&target);
        match (&reason, existing) {
            (None, None) => return Ok(()),
            (Some(new_reason), Some(old_reason)) if new_reason == old_reason => return Ok(()),
            _ => {}
        }
        if reason.is_some() {
            match &target {
                ExternalSourceTarget::Net { net } => {
                    let active = original.net_registry.record(*net).is_some_and(|record| matches!(record.state, crate::nets::State::Active {}));
                    if !active {
                        return Err(CommandError::NotFound("Unknown or inactive net identity.".into()));
                    }
                }
                ExternalSourceTarget::Pin { part, terminal } => {
                    let ordinal = parse_id(part, "component-").ok_or_else(|| CommandError::InvalidParams("Invalid part identity.".into()))?;
                    let component = original.components.get(&ordinal).ok_or_else(|| CommandError::NotFound("Unknown part instance.".into()))?;
                    let pin = component
                        .definition
                        .pins()
                        .iter()
                        .find(|pin| pin.number == *terminal)
                        .ok_or_else(|| CommandError::NotFound("Unknown terminal.".into()))?;
                    if original.component_terminal(ordinal, terminal).is_none() {
                        return Err(CommandError::InvalidParams("No placed appearance of this terminal.".into()));
                    }
                    if component.definition.power_terminal() == Some(terminal.as_str()) {
                        return Err(CommandError::InvalidParams(
                            "Ordinary power symbols only label rails; declare an external power source on a net or connector pin.".into(),
                        ));
                    }
                    if original.effective_pin(component, pin).1 == ElectricalType::NoConnect {
                        return Err(CommandError::InvalidParams("A no-connect pin cannot declare an external power source.".into()));
                    }
                }
            }
            if existing.is_none() && original.external_power_sources().len() >= MAX_EXTERNAL_SOURCES {
                return Err(CommandError::CapExceeded(format!("At most {MAX_EXTERNAL_SOURCES} external power source declarations are supported.")));
            }
        }
        let mut project =
            if original.layout.is_none() { original.with_board_folders(".").map_err(CommandError::InvalidParams)? } else { original.clone() };
        if !project.has_sheet_occurrences() {
            project = project.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
        }
        let sources = Arc::make_mut(&mut project.external_power_sources);
        if let Some(reason) = reason {
            sources.insert(target, reason);
        } else {
            sources.remove(&target);
        }
        self.change(project)
    }
}

#[cfg(test)]
mod tests;
