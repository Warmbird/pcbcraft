//! Duplicate and unannotated reference designator checks.
//!
//! Evaluates part instances within board scope using case-sensitive reference matching
//! (see `docs/design/multiboard-and-sheet-instances.md`). In the current single-board project model,
//! all project-owned part instances share one scope:
//! - `duplicate_reference`: two or more parts sharing one annotated reference produce one error
//!   naming every claimant and every placed appearance.
//! - `unannotated_reference`: a part whose reference is empty/whitespace-only or ends with `?`
//!   produces one error naming the part and every placed appearance.

use crate::{
    PartInstance, Project, SheetTarget,
    erc::{
        Batch,
        waivers::{self, Screen},
    },
    schematic::Point,
};
use serde::Serialize;
use std::collections::BTreeMap;

/// Rule id for two or more parts sharing one case-sensitive reference designator.
pub const DUPLICATE_REFERENCE: &str = "duplicate_reference";
/// Rule id for a part whose reference is empty or ends with `?`.
pub const UNANNOTATED_REFERENCE: &str = "unannotated_reference";
/// Maximum detailed findings retained in one report; `total_findings` is always exact.
pub const MAX_FINDINGS: usize = 256;

/// One placed schematic symbol belonging to an addressed part instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Appearance {
    pub part: String,
    pub sheet: SheetTarget,
    pub symbol: String,
    pub unit: String,
    pub at: Point,
}

/// One duplicate-reference or unannotated-reference finding.
///
/// Finding keys depend only on the rule id and stable identities, never report order:
/// - `duplicate_reference/<reference>/<part_1>,<part_2>,...`, or
///   `duplicate_reference/#<fingerprint>` when the plain key would exceed the waiver key limit or
///   contain control characters
/// - `unannotated_reference/<part>`
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub reference: String,
    pub parts: Vec<String>,
    pub appearances: Vec<Appearance>,
}

/// Snapshot-qualified reference designator check results.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    pub truncated: bool,
}

impl Report {
    /// Record one finding while capping retained detail at [`MAX_FINDINGS`].
    fn push(&mut self, rule: &'static str, key: String, reference: String, parts: Vec<String>, appearances: Vec<Appearance>) {
        self.total_findings += 1;
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(Finding { key, rule, severity: "error", reference, parts, appearances });
        }
        self.truncated = self.total_findings > self.findings.len();
    }
}

/// Return whether `reference` is unannotated: empty, whitespace-only, or ending with `?`
/// (such as `R?` or `?`).
pub fn is_unannotated(reference: &str) -> bool {
    let trimmed = reference.trim();
    trimmed.is_empty() || trimmed.ends_with('?')
}

/// Build a deterministic finding key that always satisfies the ERC waiver key bounds.
fn finding_key(rule: &'static str, reference: &str, ids: &[String]) -> String {
    if rule != DUPLICATE_REFERENCE {
        return format!("{rule}/{}", ids[0]);
    }
    let id_bytes: usize = ids.iter().map(String::len).sum();
    let plain_len = rule.len() + 1 + reference.len() + 1 + id_bytes + ids.len().saturating_sub(1);
    if plain_len <= waivers::MAX_KEY_LEN && !reference.chars().any(char::is_control) {
        let mut key = String::with_capacity(plain_len);
        key.push_str(rule);
        key.push('/');
        key.push_str(reference);
        key.push('/');
        for (index, id) in ids.iter().enumerate() {
            if index > 0 {
                key.push(',');
            }
            key.push_str(id);
        }
        return key;
    }
    let identity: Vec<String> = std::iter::once(reference.to_owned()).chain(ids.iter().cloned()).collect();
    format!("{rule}/#{}", waivers::fingerprint(&identity))
}

/// Collect placed appearances for a single waived finding, in part, sheet and symbol order.
fn appearances_for_parts(project: &Project, ordinals: &[u64]) -> Vec<Appearance> {
    let mut ordered = BTreeMap::new();
    for (sheet_index, sheet) in project.sheets.iter().enumerate() {
        let sheet_target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        for symbol in sheet.symbols.iter() {
            if ordinals.contains(&symbol.component) {
                ordered.insert((symbol.component, sheet_index, symbol.ordinal), (sheet_target, symbol));
            }
        }
    }
    ordered
        .into_values()
        .map(|(sheet, symbol)| Appearance {
            part: symbol.component_id(),
            sheet,
            symbol: symbol.id(),
            unit: symbol.unit_id().to_owned(),
            at: symbol.position,
        })
        .collect()
}

/// Classify parts before looking at placements: only retained findings need display addresses.
/// Groups keep reference order, followed by unannotated parts in component order. Within a
/// finding, appearances are ordered by part, sheet order and symbol ordinal as before.
/// Findings `screen` covers are left out.
pub(crate) async fn check(project: &Project, revision: u64, screen: &mut Screen<'_>, batch: &mut Batch) -> Report {
    let mut groups: BTreeMap<&str, Vec<&PartInstance>> = BTreeMap::new();
    let mut unannotated = Vec::new();
    for part in project.components.values() {
        batch.item().await;
        if is_unannotated(part.reference()) {
            unannotated.push(part);
        } else {
            groups.entry(part.reference()).or_default().push(part);
        }
    }
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };
    let mut detail_owners = BTreeMap::new();
    // Keep singleton groups in the traversal so even a clean design yields between groups.
    let duplicates = groups.into_iter().map(|(reference, parts)| (DUPLICATE_REFERENCE, reference, parts));
    let individual = unannotated.into_iter().map(|part| (UNANNOTATED_REFERENCE, part.reference(), vec![part]));
    for (rule, reference, parts) in duplicates.chain(individual) {
        batch.item().await;
        if rule == DUPLICATE_REFERENCE && parts.len() < 2 {
            continue;
        }
        let listed = report.findings.len() < MAX_FINDINGS;
        if !listed && !screen.watches() {
            report.total_findings += 1;
            report.truncated = true;
            continue;
        }
        let mut ids = Vec::with_capacity(parts.len());
        let mut ordinals = Vec::with_capacity(parts.len());
        for part in parts {
            batch.item().await;
            ordinals.push(part.ordinal);
            ids.push(part.id());
        }
        let key = finding_key(rule, reference, &ids);
        let circuit = || std::iter::once(reference.to_owned()).chain(ids.iter().cloned()).collect();
        let waived = || {
            waivers::Finding::ReferenceDesignators(Finding {
                key: key.clone(),
                rule,
                severity: "error",
                reference: reference.to_owned(),
                parts: ids.clone(),
                appearances: appearances_for_parts(project, &ordinals),
            })
        };
        if screen.covers(&key, None, circuit, waived) {
            continue;
        }
        if listed {
            let finding_index = report.findings.len();
            for ordinal in ordinals {
                detail_owners.insert(ordinal, finding_index);
            }
        }
        report.push(rule, key, reference.to_owned(), ids, Vec::new());
    }
    if !detail_owners.is_empty() {
        let mut ordered = BTreeMap::new();
        for (sheet_index, sheet) in project.sheets.iter().enumerate() {
            let sheet_target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
            for symbol in sheet.symbols.iter() {
                batch.item().await;
                if let Some(&finding) = detail_owners.get(&symbol.component) {
                    ordered.insert((symbol.component, sheet_index, symbol.ordinal), (finding, sheet_target, symbol));
                }
            }
        }
        for (_, (finding, sheet, symbol)) in ordered {
            batch.item().await;
            report.findings[finding].appearances.push(Appearance {
                part: symbol.component_id(),
                sheet,
                symbol: symbol.id(),
                unit: symbol.unit_id().to_owned(),
                at: symbol.position,
            });
        }
    }
    report
}
