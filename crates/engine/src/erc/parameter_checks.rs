//! Parameter type and unresolved reference ERC rule.
//!
//! - `parameter_type_mismatch`: instances of one part (one library symbol definition) whose field
//!   of one name (compared without case) holds a quantity on some instances and plain text on
//!   others produce one warning naming the part, the field and every instance's value. A value is
//!   read as a quantity when it is a number optionally followed by a short unit with or without a
//!   space, such as `1 %`, `10k`, `4k7` or `100 nF`; anything else is text. Empty values are
//!   ignored.
//! - `unresolved_reference`: a title block text on a sheet whose resolution leaves a parameter
//!   reference the renderer could not expand, such as `@project.REV` when the project defines no `REV`,
//!   produces one warning per sheet and reference, at the first text that shows it.
//!
//! The check is strictly read-only.

use crate::{PartInstance, Project, SheetTarget, schematic::Point};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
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
    pub symbol: String,
    pub at: Point,
}

/// One parameter finding.
///
/// Keys depend only on the rule id and stable identities, never report order:
/// - `parameter_type_mismatch/<library>/<definition>/<lower-case field name>`
/// - `unresolved_reference/<sheet>/<reference as typed>`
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
    /// Count each finding, building its detail only if there is room to retain it.
    fn push(&mut self, finding: impl FnOnce() -> Finding) {
        self.total_findings += 1;
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(finding());
        }
        self.truncated = self.total_findings > self.findings.len();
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

/// The first placed drawing of every part, in sheet order then symbol order.
fn first_appearances(project: &Project) -> BTreeMap<u64, (SheetTarget, String, Point)> {
    let mut first = BTreeMap::new();
    for sheet in project.sheets.iter() {
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let mut symbols: Vec<_> = sheet.symbols.iter().collect();
        symbols.sort_unstable_by_key(|symbol| symbol.ordinal);
        for symbol in symbols {
            first.entry(symbol.component).or_insert_with(|| (target, symbol.id(), symbol.position));
        }
    }
    first
}

/// Instances of one part sharing one field name: the instance, the field name as spelled and
/// its value.
type FieldGroup<'a> = Vec<(&'a PartInstance, &'a str, &'a str, bool)>;

/// Report fields whose values are quantities on some instances of a part and text on others.
fn check_types(project: &Project, report: &mut Report) {
    let mut groups: BTreeMap<(&str, &str, String), FieldGroup<'_>> = BTreeMap::new();
    for part in project.components() {
        for field in part.metadata.fields.values() {
            if field.value.trim().is_empty() {
                continue;
            }
            let key = (part.definition.library.as_str(), part.definition.id.as_str(), field.name.to_lowercase());
            groups.entry(key).or_default().push((part, field.name.as_str(), field.value.as_str(), is_quantity(&field.value)));
        }
    }
    let mut appearances = None;
    for ((library, definition, folded), entries) in groups {
        if !entries.first().is_some_and(|(_, _, _, kind)| entries.iter().any(|(_, _, _, other)| kind != other)) {
            continue;
        }
        report.push(|| {
            let first = appearances.get_or_insert_with(|| first_appearances(project));
            Finding {
                key: format!("{PARAMETER_TYPE_MISMATCH}/{library}/{definition}/{folded}"),
                rule: PARAMETER_TYPE_MISMATCH,
                severity: "warning",
                definition: Some(format!("{library}/{definition}")),
                field: entries.first().map(|(_, name, _, _)| (*name).to_owned()),
                values: entries
                    .iter()
                    .map(|(part, _, value, quantity)| FieldValue {
                        part: part.id(),
                        reference: part.reference().to_owned(),
                        value: (*value).to_owned(),
                        kind: if *quantity { "quantity" } else { "text" },
                    })
                    .collect(),
                appearances: entries
                    .iter()
                    .filter_map(|(part, _, _, _)| {
                        first.get(&part.ordinal).map(|(sheet, symbol, at)| Appearance {
                            part: part.id(),
                            sheet: *sheet,
                            symbol: symbol.clone(),
                            at: *at,
                        })
                    })
                    .collect(),
                reference: None,
                sheet: None,
                text: None,
                at: None,
            }
        });
    }
}

/// Report rendered title block references that remain unexpanded, once per sheet and spelling.
/// Resolve with a single Browser-order index, not one traversal per sheet or per reference.
fn check_references(project: &Project, report: &mut Report) {
    let order: BTreeMap<_, _> = project.page_order().into_iter().enumerate().map(|(index, target)| (target.sheet, index + 1)).collect();
    for sheet in project.sheets.iter() {
        let Some(page) = sheet.page() else {
            continue;
        };
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let page_number = order.get(&target.sheet).copied().unwrap_or(0);
        let frame = page.frame(&|text| project.resolve_text_for_known_sheet(sheet, page_number, order.len(), text));
        let mut seen = BTreeSet::new();
        for text in &frame.texts {
            for span in &text.unknown {
                let Some(raw) = text.text.get(span.clone()) else { continue };
                if !seen.insert(raw) {
                    continue;
                }
                report.push(|| Finding {
                    key: format!("{UNRESOLVED_REFERENCE}/{}/{raw}", target.id()),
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
                });
            }
        }
    }
}

/// Evaluate parameter types and title block references on `project`, stamped with `revision`.
///
/// Read-only: changes no project data, revision or history. Type mismatches come first in
/// part definition and field name order, then unresolved references in sheet order, so two runs
/// on one revision produce identical findings in identical order.
pub fn check(project: &Project, revision: u64) -> Report {
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };
    check_types(project, &mut report);
    check_references(project, &mut report);
    report
}

#[cfg(test)]
#[path = "parameter_checks_tests.rs"]
mod tests;
