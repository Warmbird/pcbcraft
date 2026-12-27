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
    Batch,
    occurrences::{Claimant, Scope},
    references,
    waivers::{self, Screen},
};
use crate::{Project, SheetTarget, schematic::Point};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Rule id for one field holding a quantity on some instances of a part and text on others.
pub const PARAMETER_TYPE_MISMATCH: &str = "parameter_type_mismatch";
/// Rule id for a title block reference the frame renderer could not expand.
pub const UNRESOLVED_REFERENCE: &str = "unresolved_reference";
/// Maximum detailed findings retained in one report; `total_findings` is always exact.
pub const MAX_FINDINGS: usize = 256;
/// Longest unit text after the number that still reads as a quantity, in characters.
const MAX_UNIT_CHARS: usize = 6;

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

/// Instances of one part sharing one field name: the instance, the field name as spelled,
/// its value and whether that value reads as a quantity.
type FieldGroup<'a> = Vec<(Claimant<'a>, &'a str, &'a str, bool)>;

/// Circuit fingerprint inputs for a parameter type mismatch waiver: part definition, field name,
/// each contributing part's id/value/kind, and added-channel identities when present.
fn type_mismatch_circuit(scope: &Scope<'_>, library: &str, definition: &str, folded: &str, entries: &FieldGroup<'_>) -> Vec<String> {
    let has_added_channel = entries.iter().any(|(part, _, _, _)| scope.added_channel(part.circuit).is_some());
    let mut data = Vec::with_capacity(4 + entries.len() * (3 + usize::from(has_added_channel)));
    data.push(library.to_owned());
    data.push(definition.to_owned());
    data.push(folded.to_owned());
    data.push(entries.len().to_string());
    for (part, _, value, quantity) in entries {
        data.push(part.id());
        data.push((*value).to_owned());
        data.push(if *quantity { "quantity" } else { "text" }.to_owned());
    }
    if has_added_channel {
        for (part, _, _, _) in entries {
            data.push(scope.added_channel(part.circuit).map_or_else(String::new, |(id, _)| id.to_string()));
        }
    }
    data
}

/// Circuit fingerprint inputs for an unresolved title block reference waiver: sheet, spelling and
/// how many times that spelling stays unresolved in the sheet's frame texts.
fn unresolved_reference_circuit(sheet: Uuid, raw: &str, occurrences: usize) -> Vec<String> {
    vec![sheet.to_string(), raw.to_owned(), occurrences.to_string()]
}

/// Keep the first placed drawing for each ordinal in `ordinals` from `appearances`.
fn first_appearances_in_order(ordinals: &[u64], appearances: Vec<references::Appearance>) -> Vec<Appearance> {
    let mut first = HashMap::<String, Appearance>::new();
    for at in appearances {
        first.entry(at.part.clone()).or_insert_with(|| Appearance::from(at));
    }
    ordinals.iter().filter_map(|ordinal| first.get(&format!("component-{ordinal}")).cloned()).collect()
}

/// Report fields whose values are quantities on some instances of a part and text on others.
async fn check_types(project: &Project, scope: &Scope<'_>, screen: &mut Screen<'_>, report: &mut Report, batch: &mut Batch) {
    let mut groups: BTreeMap<(&str, &str, String), FieldGroup<'_>> = BTreeMap::new();
    for part in scope.parts(project) {
        batch.item().await;
        for field in part.source.metadata.fields.values() {
            batch.item().await;
            if field.value.trim().is_empty() {
                continue;
            }
            let key = (part.source.definition.library.as_str(), part.source.definition.id.as_str(), field.name.to_lowercase());
            groups.entry(key).or_default().push((part, field.name.as_str(), field.value.as_str(), is_quantity(&field.value)));
        }
    }
    let mut pending_appearances: Vec<(usize, Vec<u64>)> = Vec::new();
    let mut needed_ordinals: HashSet<u64> = HashSet::new();
    for ((library, definition, folded), entries) in groups {
        batch.item().await;
        if !entries.first().is_some_and(|(_, _, _, kind)| entries.iter().any(|(_, _, _, other)| kind != other)) {
            continue;
        }
        let listed = report.keeps_detail();
        if !listed && !screen.watches() {
            report.record_overflow();
            continue;
        }
        let key = type_mismatch_key(library, definition, &folded);
        let circuit = || type_mismatch_circuit(scope, library, definition, &folded, &entries);
        let build_finding = |appearances: Vec<Appearance>| Finding {
            key: key.clone(),
            rule: PARAMETER_TYPE_MISMATCH,
            severity: "warning",
            definition: Some(format!("{library}/{definition}")),
            field: entries.first().map(|(_, name, _, _)| (*name).to_owned()),
            values: entries
                .iter()
                .map(|(part, _, value, quantity)| FieldValue {
                    part: part.id(),
                    reference: part.reference.to_owned(),
                    value: (*value).to_owned(),
                    kind: if *quantity { "quantity" } else { "text" },
                })
                .collect(),
            appearances,
            reference: None,
            sheet: None,
            text: None,
            at: None,
        };
        if screen.covers(&key, None, circuit, || {
            let ordinals: Vec<u64> = entries.iter().map(|(part, _, _, _)| part.ordinal).collect();
            let appearances = first_appearances_in_order(&ordinals, scope.appearances_for(project, &ordinals));
            waivers::Finding::Parameters(build_finding(appearances))
        }) {
            continue;
        }
        if listed {
            let finding_index = report.findings.len();
            let ordinals: Vec<u64> = entries.iter().map(|(part, _, _, _)| part.ordinal).collect();
            needed_ordinals.extend(ordinals.iter().copied());
            pending_appearances.push((finding_index, ordinals));
            report.push(build_finding(Vec::new()));
        } else {
            report.record_overflow();
        }
    }
    if !needed_ordinals.is_empty() {
        let by_part = scope.placements(project, |id| needed_ordinals.contains(&id), batch).await;
        for (finding_index, ordinals) in pending_appearances {
            let finding = &mut report.findings[finding_index];
            for ordinal in ordinals {
                batch.item().await;
                if let Some(first) = by_part.get(&ordinal).and_then(|list| list.first()) {
                    finding.appearances.push(Appearance::from(first.appearance()));
                }
            }
        }
    }
}

/// Report rendered title block references that remain unexpanded, once per sheet and spelling.
/// Resolve with a single Browser-order index, not one traversal per sheet or per reference.
async fn check_references(project: &Project, screen: &mut Screen<'_>, report: &mut Report, batch: &mut Batch) {
    let order: BTreeMap<_, _> = project.page_order().into_iter().enumerate().map(|(index, target)| (target.sheet, index + 1)).collect();
    for sheet in project.sheets.iter() {
        batch.item().await;
        let Some(page) = sheet.page() else {
            continue;
        };
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let page_number = order.get(&target.sheet).copied().unwrap_or(0);
        let frame = page.frame(&|text| project.resolve_text_for_known_sheet(sheet, page_number, order.len(), text));
        let mut seen_order: Vec<&str> = Vec::new();
        let mut entries = BTreeMap::<&str, (usize, usize)>::new();
        for (text_index, text) in frame.texts.iter().enumerate() {
            for span in &text.unknown {
                let Some(raw) = text.text.get(span.clone()) else { continue };
                entries
                    .entry(raw)
                    .and_modify(|(_, count)| *count += 1)
                    .or_insert_with(|| {
                        seen_order.push(raw);
                        (text_index, 1)
                    });
            }
        }
        for raw in seen_order {
            batch.item().await;
            let (text_index, count) = entries[raw];
            let listed = report.keeps_detail();
            if !listed && !screen.watches() {
                report.record_overflow();
                continue;
            }
            let key = unresolved_reference_key(target.id(), raw);
            let text = &frame.texts[text_index];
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
                text: Some(text.text.clone()),
                at: Some(text.at),
            };
            if screen.covers(&key, None, || unresolved_reference_circuit(target.id(), raw, count), || waivers::Finding::Parameters(build_finding())) {
                continue;
            }
            if listed {
                report.push(build_finding());
            } else {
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
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };
    check_types(project, scope, screen, &mut report, batch).await;
    check_references(project, screen, &mut report, batch).await;
    report
}

#[cfg(test)]
#[path = "parameter_checks_tests.rs"]
mod tests;
