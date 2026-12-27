//! Parameter type and unresolved reference ERC rule.
//!
//! - `parameter_type_mismatch`: instances of one part (one library symbol definition) whose field
//!   of one name (compared without case) holds a quantity on some instances and plain text on
//!   others produce one warning naming the part, the field and every instance's value. A value is
//!   read as a quantity when it is a number optionally followed by a short unit with or without a
//!   space, such as `1 %`, `10k`, `4k7` or `100 nF`; anything else is text. Empty values are
//!   ignored.
//! - `unresolved_reference`: a title block text on a sheet whose resolution leaves a parameter
//!   reference the renderer could not expand, such as `@project.REV` when the project defines no
//!   `REV`, produces one warning per sheet and reference, at the first text that shows it.
//!
//! The check is strictly read-only.

use super::{
    Batch, budget,
    occurrences::Scope,
    references,
    waivers::{self, Screen},
};
use crate::{Project, SheetTarget, schematic::Point};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashSet, btree_map::Entry},
    fmt::Write as _,
};
use uuid::Uuid;

/// Rule id for one field holding a quantity on some instances of a part and text on others.
pub const PARAMETER_TYPE_MISMATCH: &str = "parameter_type_mismatch";
/// Rule id for a title block reference the frame renderer could not expand.
pub const UNRESOLVED_REFERENCE: &str = "unresolved_reference";
/// Maximum detailed findings retained in one report; `total_findings` is always exact.
pub const MAX_FINDINGS: usize = 256;
/// Longest unit text after the number that still reads as a quantity, in characters.
const MAX_UNIT_CHARS: usize = 6;
/// Pre-clone detail budget matching the ERC wire frame limit so oversized value detail is never
/// materialized only to be discarded during final report fitting.
const DEFAULT_DETAIL_BUDGET: usize = budget::MAX_FRAME_BYTES;

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    ScanFields,
    TypeFingerprint,
    TypeEstimate,
    TypeBuild,
    Placements,
    FillAppearances,
    ReferenceIndex,
    ResolveFrameText,
    References,
}

#[cfg(test)]
impl Phase {
    const COUNT: usize = 9;
}

#[cfg(test)]
std::thread_local! {
    static CURRENT_PHASE: std::cell::Cell<Phase> = const { std::cell::Cell::new(Phase::ScanFields) };
    static BUILT_TYPE_FINDINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
macro_rules! set_phase {
    ($phase:ident) => {
        CURRENT_PHASE.with(|slot| slot.set(Phase::$phase));
    };
}

#[cfg(not(test))]
macro_rules! set_phase {
    ($phase:ident) => {};
}

#[cfg(test)]
fn note_built_type_finding() {
    BUILT_TYPE_FINDINGS.with(|count| count.set(count.get() + 1));
}

#[cfg(not(test))]
fn note_built_type_finding() {}

/// One instance's value of the mismatched field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FieldValue {
    pub part: String,
    pub reference: String,
    pub value: String,
    /// `quantity` or `text`.
    pub kind: &'static str,
}

/// One placed drawing of an instance named by a type mismatch finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Appearance {
    pub part: String,
    pub sheet: SheetTarget,
    /// Expanded channel address. `sheet` and `symbol` still locate the shared drawing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub occurrence: Option<Uuid>,
    pub symbol: String,
    pub at: Point,
}

impl From<references::Appearance> for Appearance {
    fn from(at: references::Appearance) -> Self {
        Self { part: at.part, sheet: at.sheet, occurrence: at.occurrence, symbol: at.symbol, at: at.at }
    }
}

/// One parameter finding.
///
/// Keys depend only on the rule id and stable identities, never report order:
/// - `parameter_type_mismatch/<library>/<definition>/<lower-case field name>`, or
///   `parameter_type_mismatch/#<fingerprint>` when the plain key would exceed the waiver key limit
///   or contain control characters
/// - `unresolved_reference/<sheet>/<reference as typed>`, or `unresolved_reference/#<fingerprint>`
///   when the plain key would exceed the waiver key limit or contain control characters
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    /// The part as `<library>/<definition>`, for a type mismatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
    /// The field name as the first instance spells it, for a type mismatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Every instance's nonempty value, in part order, for a type mismatch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<FieldValue>,
    /// The first placed drawing of each instance in `values`, for a type mismatch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub appearances: Vec<Appearance>,
    /// The unresolved reference as typed, for an unresolved reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// The sheet whose title block shows it, for an unresolved reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<SheetTarget>,
    /// The title block text as drawn, for an unresolved reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Where that text is anchored on the sheet, for an unresolved reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Point>,
}

/// Snapshot-qualified parameter check results.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

impl Report {
    /// Record one finding while capping retained detail at [`MAX_FINDINGS`].
    fn push(&mut self, finding: Finding) {
        self.total_findings += 1;
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(finding);
        } else {
            self.truncated = true;
        }
    }

    /// Record a finding beyond [`MAX_FINDINGS`] without building retained detail.
    fn record_overflow(&mut self) {
        self.total_findings += 1;
        self.truncated = true;
    }

    /// Whether a further finding's detail would still be retained.
    fn keeps_detail(&self) -> bool {
        self.findings.len() < MAX_FINDINGS
    }
}

/// Characters a unit may hold besides letters and digits.
fn unit_symbol(c: char) -> bool {
    matches!(c, '%' | '°' | 'Ω' | 'µ' | '/')
}

/// Whether `value` reads as a quantity: an optional sign, a decimal number, then at most a
/// short unit (letters, digits after a prefix such as `4k7`, `%`, `°`, `Ω`) with an optional
/// space before it.
pub fn is_quantity(value: &str) -> bool {
    let value = value.trim();
    let unsigned = value.strip_prefix(['+', '-', '±']).unwrap_or(value);
    let digits_end = unsigned.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(unsigned.len());
    let (number, unit) = unsigned.split_at(digits_end);
    if !number.chars().any(|c| c.is_ascii_digit()) || number.matches('.').count() > 1 {
        return false;
    }
    let unit = unit.strip_prefix(' ').unwrap_or(unit);
    if unit.chars().count() > MAX_UNIT_CHARS {
        return false;
    }
    match unit.chars().next() {
        None => true,
        Some(first) => (first.is_alphabetic() || unit_symbol(first)) && unit.chars().all(|c| c.is_alphanumeric() || unit_symbol(c)),
    }
}

/// Build a deterministic key for a parameter type mismatch within the ERC waiver key bounds.
fn type_mismatch_key(library: &str, definition: &str, folded: &str) -> String {
    let plain_len = PARAMETER_TYPE_MISMATCH.len() + 1 + library.len() + 1 + definition.len() + 1 + folded.len();
    if plain_len <= waivers::MAX_KEY_LEN
        && !library.chars().any(char::is_control)
        && !definition.chars().any(char::is_control)
        && !folded.chars().any(char::is_control)
    {
        return format!("{PARAMETER_TYPE_MISMATCH}/{library}/{definition}/{folded}");
    }
    let identity = [library.to_owned(), definition.to_owned(), folded.to_owned()];
    format!("{PARAMETER_TYPE_MISMATCH}/#{}", waivers::fingerprint(&identity))
}

/// Build a deterministic key for an unresolved title block reference within the ERC waiver key bounds.
fn unresolved_reference_key(sheet: Uuid, raw: &str) -> String {
    let sheet_id = sheet.to_string();
    let plain_len = UNRESOLVED_REFERENCE.len() + 1 + sheet_id.len() + 1 + raw.len();
    if plain_len <= waivers::MAX_KEY_LEN && !raw.chars().any(char::is_control) {
        return format!("{UNRESOLVED_REFERENCE}/{sheet_id}/{raw}");
    }
    let identity = [sheet_id, raw.to_owned()];
    format!("{UNRESOLVED_REFERENCE}/#{}", waivers::fingerprint(&identity))
}

/// One contributing instance in a field group, borrowing source text without cloning.
#[derive(Clone, Copy)]
struct Contributor<'a> {
    ordinal: u64,
    reference: &'a str,
    circuit: Option<Uuid>,
    value: &'a str,
    quantity: bool,
}

/// Incremental state for instances of one part sharing one case-folded field name.
struct FieldGroupState<'a> {
    first_name: &'a str,
    entries: Vec<Contributor<'a>>,
    first_kind: bool,
    mixed: bool,
    has_added_channel: bool,
}

/// Pre-clone detail budget that retains a fitting prefix of whole findings while giving waived
/// findings priority over active findings (matching `budget::fit`).
struct DetailBudget {
    limit: usize,
    active_bytes: usize,
    waived_bytes: usize,
    active_sizes: Vec<usize>,
    active_stopped: bool,
    waived_stopped: bool,
}

impl DetailBudget {
    fn new(limit: usize) -> Self {
        Self { limit, active_bytes: 0, waived_bytes: 0, active_sizes: Vec::new(), active_stopped: false, waived_stopped: false }
    }

    fn active_remaining(&self) -> usize {
        self.limit.saturating_sub(self.waived_bytes.saturating_add(self.active_bytes))
    }

    fn waived_remaining(&self) -> usize {
        self.limit.saturating_sub(self.waived_bytes)
    }

    fn reserve_active(&mut self, bytes: usize) -> bool {
        if self.active_stopped || bytes > self.active_remaining() {
            self.active_stopped = true;
            return false;
        }
        self.active_bytes = self.active_bytes.saturating_add(bytes);
        self.active_sizes.push(bytes);
        true
    }

    fn evict_all_active(&mut self, report: &mut Report, pending_active: Option<&mut Vec<Vec<u64>>>) {
        if !report.findings.is_empty() {
            report.findings.clear();
            report.truncated = true;
        }
        if let Some(pending) = pending_active {
            pending.clear();
        }
        self.active_sizes.clear();
        self.active_bytes = 0;
        self.active_stopped = true;
    }

    fn reserve_waived(&mut self, bytes: Option<usize>, report: &mut Report, mut pending_active: Option<&mut Vec<Vec<u64>>>) -> bool {
        if self.waived_stopped {
            self.evict_all_active(report, pending_active);
            return false;
        }
        let Some(bytes) = bytes else {
            self.waived_stopped = true;
            self.evict_all_active(report, pending_active);
            return false;
        };
        if bytes > self.waived_remaining() {
            self.waived_stopped = true;
            self.evict_all_active(report, pending_active);
            return false;
        }
        while self.waived_bytes.saturating_add(self.active_bytes).saturating_add(bytes) > self.limit {
            let Some(size) = self.active_sizes.pop() else { break };
            report.findings.pop();
            if let Some(pending) = &mut pending_active {
                pending.pop();
            }
            self.active_bytes = self.active_bytes.saturating_sub(size);
            self.active_stopped = true;
            report.truncated = true;
        }
        self.waived_bytes = self.waived_bytes.saturating_add(bytes);
        true
    }
}

/// Number of ASCII digits in `value` when formatted in base 10.
fn decimal_len(mut value: u64) -> usize {
    let mut len = 1;
    while value >= 10 {
        value /= 10;
        len += 1;
    }
    len
}

/// Number of ASCII bytes in `value` when formatted in base 10, including `-`.
fn signed_decimal_len(value: i64) -> usize {
    usize::from(value < 0) + decimal_len(value.unsigned_abs())
}

/// Exact compact JSON byte length of a serialized string, including quotes and escapes.
fn json_str_len(s: &str) -> usize {
    let mut len = 2usize;
    for &b in s.as_bytes() {
        len = len.saturating_add(match b {
            b'"' | b'\\' | b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1f => 6,
            _ => 1,
        });
    }
    len
}

/// Conservative serialized JSON byte estimate for the `Waived` wrapper around a finding.
fn estimate_waived_wrapper_bytes(waiver: &waivers::Waiver) -> usize {
    // {"id":{"key":...[,"sheet":"<36>"]},"reason":...,"finding":...},
    37usize
        .saturating_add(json_str_len(&waiver.finding.key))
        .saturating_add(if waiver.finding.sheet.is_some() { 49 } else { 0 })
        .saturating_add(json_str_len(&waiver.reason))
}

/// Conservative serialized JSON byte estimate for a `parameter_type_mismatch` finding, stepped
/// per contributor before cloning any values. Returns `None` once the sum exceeds `max_bytes`.
async fn estimate_type_mismatch_bytes(
    key: &str,
    library: &str,
    definition: &str,
    group: &FieldGroupState<'_>,
    max_bytes: usize,
    batch: &mut Batch,
) -> Option<usize> {
    set_phase!(TypeEstimate);
    // {"key":...,"rule":"parameter_type_mismatch","severity":"warning","definition":...,
    //  "field":...,"values":[...],"appearances":[...]},
    let def_len = json_str_len(library).saturating_add(1).saturating_add(json_str_len(definition)).saturating_sub(2);
    let mut bytes = 117usize.saturating_add(json_str_len(key)).saturating_add(def_len).saturating_add(json_str_len(group.first_name));
    if bytes > max_bytes {
        return None;
    }
    for entry in &group.entries {
        batch.item().await;
        let ord_len = decimal_len(entry.ordinal);
        // {"part":"component-N","reference":...,"value":...,"kind":"quantity"},
        let value_bytes = 54usize
            .saturating_add(if entry.quantity { 8 } else { 4 })
            .saturating_add(ord_len)
            .saturating_add(json_str_len(entry.reference))
            .saturating_add(json_str_len(entry.value));
        // {"part":"component-N","sheet":{"project":"<36>","sheet":"<36>"},
        //  ["occurrence":"<36>",]"symbol":"symbol-N","at":{"x_nm":...,"y_nm":...}},
        let appearance_bytes = 230usize.saturating_add(ord_len).saturating_add(if entry.circuit.is_some() { 52 } else { 0 });
        bytes = bytes.saturating_add(value_bytes).saturating_add(appearance_bytes);
        if bytes > max_bytes {
            return None;
        }
    }
    Some(bytes)
}

/// Conservative serialized JSON byte estimate for an `unresolved_reference` finding.
fn estimate_unresolved_reference_bytes(key: &str, raw: &str, text: &str, at: Point) -> usize {
    // {"key":...,"rule":"unresolved_reference","severity":"warning","reference":...,
    //  "sheet":{"project":"<36>","sheet":"<36>"},"text":...,"at":{"x_nm":...,"y_nm":...}},
    210usize
        .saturating_add(json_str_len(key))
        .saturating_add(json_str_len(raw))
        .saturating_add(json_str_len(text))
        .saturating_add(signed_decimal_len(at.x_nm))
        .saturating_add(signed_decimal_len(at.y_nm))
}

/// Stream the circuit fingerprint for a parameter type mismatch waiver without materializing
/// intermediate value strings, yielding cooperatively per contributor.
async fn type_mismatch_circuit_batched(
    scope: &Scope<'_>,
    library: &str,
    definition: &str,
    folded: &str,
    group: &FieldGroupState<'_>,
    batch: &mut Batch,
) -> String {
    set_phase!(TypeFingerprint);
    let mut hasher = waivers::CircuitHasher::new();
    let mut buf = String::with_capacity(40);
    hasher.push(library);
    hasher.push(definition);
    hasher.push(folded);
    let _ = write!(&mut buf, "{}", group.entries.len());
    hasher.push(&buf);
    for entry in &group.entries {
        batch.item().await;
        buf.clear();
        let _ = write!(&mut buf, "component-{}", entry.ordinal);
        hasher.push(&buf);
        hasher.push(entry.value);
        hasher.push(if entry.quantity { "quantity" } else { "text" });
    }
    if group.has_added_channel {
        for entry in &group.entries {
            batch.item().await;
            if let Some((id, _)) = scope.added_channel(entry.circuit) {
                buf.clear();
                let _ = write!(&mut buf, "{id}");
                hasher.push(&buf);
            } else {
                hasher.push("");
            }
        }
    }
    hasher.finish()
}

/// Build one `parameter_type_mismatch` finding and its contributor ordinals cooperatively.
async fn build_type_mismatch_finding(
    key: &str,
    library: &str,
    definition: &str,
    group: &FieldGroupState<'_>,
    batch: &mut Batch,
) -> (Finding, Vec<u64>) {
    set_phase!(TypeBuild);
    note_built_type_finding();
    let mut values = Vec::with_capacity(group.entries.len());
    let mut ordinals = Vec::with_capacity(group.entries.len());
    for entry in &group.entries {
        batch.item().await;
        ordinals.push(entry.ordinal);
        values.push(FieldValue {
            part: format!("component-{}", entry.ordinal),
            reference: entry.reference.to_owned(),
            value: entry.value.to_owned(),
            kind: if entry.quantity { "quantity" } else { "text" },
        });
    }
    let finding = Finding {
        key: key.to_owned(),
        rule: PARAMETER_TYPE_MISMATCH,
        severity: "warning",
        definition: Some(format!("{library}/{definition}")),
        field: Some(group.first_name.to_owned()),
        values,
        appearances: Vec::new(),
        reference: None,
        sheet: None,
        text: None,
        at: None,
    };
    (finding, ordinals)
}

/// Circuit fingerprint inputs for an unresolved title block reference waiver: sheet, spelling and
/// how many times that spelling stays unresolved in the sheet's frame texts.
fn unresolved_reference_circuit(sheet: Uuid, raw: &str, occurrences: usize) -> Vec<String> {
    vec![sheet.to_string(), raw.to_owned(), occurrences.to_string()]
}

/// Report fields whose values are quantities on some instances of a part and text on others.
async fn check_types(
    project: &Project,
    scope: &Scope<'_>,
    screen: &mut Screen<'_>,
    report: &mut Report,
    budget: &mut DetailBudget,
    batch: &mut Batch,
) {
    set_phase!(ScanFields);
    let mut groups: BTreeMap<(&str, &str, String), FieldGroupState<'_>> = BTreeMap::new();
    for part in scope.parts(project) {
        batch.item().await;
        let is_added = scope.added_channel(part.circuit).is_some();
        for field in part.source.metadata.fields.values() {
            batch.item().await;
            if field.value.trim().is_empty() {
                continue;
            }
            let key = (part.source.definition.library.as_str(), part.source.definition.id.as_str(), field.name.to_lowercase());
            let quantity = is_quantity(&field.value);
            let contributor =
                Contributor { ordinal: part.ordinal, reference: part.reference, circuit: part.circuit, value: field.value.as_str(), quantity };
            match groups.entry(key) {
                Entry::Vacant(slot) => {
                    slot.insert(FieldGroupState {
                        first_name: field.name.as_str(),
                        entries: vec![contributor],
                        first_kind: quantity,
                        mixed: false,
                        has_added_channel: is_added,
                    });
                }
                Entry::Occupied(mut slot) => {
                    let state = slot.get_mut();
                    state.mixed |= state.first_kind != quantity;
                    state.has_added_channel |= is_added;
                    state.entries.push(contributor);
                }
            }
        }
    }
    let mut pending_active: Vec<Vec<u64>> = Vec::new();
    let mut pending_waived: Vec<(usize, Vec<u64>)> = Vec::new();
    for ((library, definition, folded), group) in groups {
        set_phase!(ScanFields);
        batch.item().await;
        if !group.mixed {
            continue;
        }
        let listed = report.keeps_detail() && !budget.active_stopped;
        if !listed && !screen.watches() {
            budget.active_stopped = true;
            report.record_overflow();
            continue;
        }
        let key = type_mismatch_key(library, definition, &folded);
        if screen.watches_finding(&key, None) {
            let circuit = type_mismatch_circuit_batched(scope, library, definition, &folded, &group, batch).await;
            if let Some(waiver) = screen.accept_circuit(&key, None, circuit) {
                let wrapper = estimate_waived_wrapper_bytes(waiver);
                let est = if budget.waived_stopped || wrapper > budget.waived_remaining() {
                    None
                } else {
                    estimate_type_mismatch_bytes(&key, library, definition, &group, budget.waived_remaining() - wrapper, batch)
                        .await
                        .map(|finding_bytes| finding_bytes.saturating_add(wrapper))
                };
                if budget.reserve_waived(est, report, Some(&mut pending_active)) {
                    let (finding, ordinals) = build_type_mismatch_finding(&key, library, definition, &group, batch).await;
                    let waived_index = screen.push_waived(waiver, waivers::Finding::Parameters(finding));
                    pending_waived.push((waived_index, ordinals));
                } else {
                    screen.mark_waived_truncated();
                }
                continue;
            }
        }
        if !listed {
            budget.active_stopped = true;
            report.record_overflow();
            continue;
        }
        let est = estimate_type_mismatch_bytes(&key, library, definition, &group, budget.active_remaining(), batch).await;
        if let Some(est) = est
            && budget.reserve_active(est)
        {
            let (finding, ordinals) = build_type_mismatch_finding(&key, library, definition, &group, batch).await;
            pending_active.push(ordinals);
            report.push(finding);
        } else {
            budget.active_stopped = true;
            report.record_overflow();
        }
    }
    if !pending_active.is_empty() || !pending_waived.is_empty() {
        set_phase!(Placements);
        let mut needed_ordinals = HashSet::new();
        for ordinals in &pending_active {
            for &ordinal in ordinals {
                batch.item().await;
                needed_ordinals.insert(ordinal);
            }
        }
        for (_, ordinals) in &pending_waived {
            for &ordinal in ordinals {
                batch.item().await;
                needed_ordinals.insert(ordinal);
            }
        }
        let by_part = scope.first_placements(project, |id| needed_ordinals.contains(&id), batch).await;
        set_phase!(FillAppearances);
        for (finding_index, ordinals) in pending_active.into_iter().enumerate() {
            let finding = &mut report.findings[finding_index];
            for ordinal in ordinals {
                batch.item().await;
                if let Some(first) = by_part.get(&ordinal) {
                    finding.appearances.push(Appearance::from(first.appearance()));
                }
            }
        }
        for (waived_index, ordinals) in pending_waived {
            let Some(finding) = screen.waived_parameter_mut(waived_index) else { continue };
            for ordinal in ordinals {
                batch.item().await;
                if let Some(first) = by_part.get(&ordinal) {
                    finding.appearances.push(Appearance::from(first.appearance()));
                }
            }
        }
    }
}

/// Report rendered title block references that remain unexpanded, once per sheet and spelling.
/// Resolve with a single Browser-order index and one shared batched native reference index, not
/// one traversal per sheet or per reference.
async fn check_references(project: &Project, screen: &mut Screen<'_>, report: &mut Report, budget: &mut DetailBudget, batch: &mut Batch) {
    let order: BTreeMap<_, _> = project.page_order().into_iter().enumerate().map(|(index, target)| (target.sheet, index + 1)).collect();
    let mut reference_index: Option<crate::parameters::ReferenceIndex<'_>> = None;
    for sheet in project.sheets.iter() {
        set_phase!(References);
        batch.item().await;
        let Some(page) = sheet.page() else {
            continue;
        };
        let Some(template) = page.template() else {
            continue;
        };
        if reference_index.is_none() {
            set_phase!(ReferenceIndex);
            reference_index = Some(crate::parameters::ReferenceIndex::build_batched(project, batch).await);
            set_phase!(References);
        }
        let Some(references) = reference_index.as_ref() else {
            continue;
        };
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let page_number = order.get(&target.sheet).copied().unwrap_or(0);
        let mut resolved_texts: Vec<(Point, crate::parameters::Resolved)> = Vec::new();
        for (at, raw_text) in template.text_items(page) {
            set_phase!(ResolveFrameText);
            batch.item().await;
            let resolved = project.resolve_text_for_known_sheet_batched(sheet, page_number, order.len(), references, raw_text, batch).await;
            if !resolved.unknown_spans.is_empty() {
                resolved_texts.push((at, resolved));
            }
        }
        set_phase!(References);
        let mut seen_order: Vec<&str> = Vec::new();
        let mut entries = BTreeMap::<&str, (usize, usize)>::new();
        for (text_index, (_, resolved)) in resolved_texts.iter().enumerate() {
            batch.item().await;
            for span in &resolved.unknown_spans {
                batch.item().await;
                let Some(raw) = resolved.text.get(span.clone()) else { continue };
                entries.entry(raw).and_modify(|(_, count)| *count += 1).or_insert_with(|| {
                    seen_order.push(raw);
                    (text_index, 1)
                });
            }
        }
        for raw in seen_order {
            batch.item().await;
            let (text_index, count) = entries[raw];
            let listed = report.keeps_detail() && !budget.active_stopped;
            if !listed && !screen.watches() {
                budget.active_stopped = true;
                report.record_overflow();
                continue;
            }
            let key = unresolved_reference_key(target.id(), raw);
            let (at, resolved) = &resolved_texts[text_index];
            let build_finding = || Finding {
                key: key.clone(),
                rule: UNRESOLVED_REFERENCE,
                severity: "warning",
                definition: None,
                field: None,
                values: Vec::new(),
                appearances: Vec::new(),
                reference: Some(raw.to_owned()),
                sheet: Some(target),
                text: Some(resolved.text.clone()),
                at: Some(*at),
            };
            if screen.watches_finding(&key, None) {
                let circuit = waivers::fingerprint(&unresolved_reference_circuit(target.id(), raw, count));
                if let Some(waiver) = screen.accept_circuit(&key, None, circuit) {
                    let est =
                        estimate_unresolved_reference_bytes(&key, raw, &resolved.text, *at).saturating_add(estimate_waived_wrapper_bytes(waiver));
                    if budget.reserve_waived(Some(est), report, None) {
                        screen.push_waived(waiver, waivers::Finding::Parameters(build_finding()));
                    } else {
                        screen.mark_waived_truncated();
                    }
                    continue;
                }
            }
            if listed {
                let est = estimate_unresolved_reference_bytes(&key, raw, &resolved.text, *at);
                if budget.reserve_active(est) {
                    report.push(build_finding());
                } else {
                    budget.active_stopped = true;
                    report.record_overflow();
                }
            } else {
                budget.active_stopped = true;
                report.record_overflow();
            }
        }
    }
}

/// Evaluate parameter types and title block references on `project`, stamped with `revision`,
/// in resumable batches.
///
/// Read-only: changes no project data, revision or history. Type mismatches come first in
/// part definition and field name order, then unresolved references in sheet order, so two runs
/// on one revision produce identical findings in identical order. Findings `screen` covers are
/// left out.
pub(super) async fn check(project: &Project, revision: u64, scope: &Scope<'_>, screen: &mut Screen<'_>, batch: &mut Batch) -> Report {
    check_with_budget(project, revision, scope, screen, batch, DEFAULT_DETAIL_BUDGET).await
}

/// Evaluate parameter checks under an explicit pre-clone detail byte budget.
async fn check_with_budget(
    project: &Project,
    revision: u64,
    scope: &Scope<'_>,
    screen: &mut Screen<'_>,
    batch: &mut Batch,
    detail_budget: usize,
) -> Report {
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };
    let mut budget = DetailBudget::new(detail_budget);
    check_types(project, scope, screen, &mut report, &mut budget, batch).await;
    check_references(project, screen, &mut report, &mut budget, batch).await;
    report
}

#[cfg(test)]
#[path = "parameter_checks_tests.rs"]
mod tests;
