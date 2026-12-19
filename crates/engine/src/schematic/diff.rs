//! Read-only comparison of parts, properties and pin connections in two versions of one project.
//!
//! Parts are matched by component ID (`component-N`). The comparison reads two decoded
//! projects, writes nothing and stores nothing new.

mod connections;
pub use connections::{ConnectionRow, NetTie, PinState};

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use serde::Serialize;
use uuid::Uuid;

use crate::{
    Project,
    identity::Kind,
    netlist::{
        Component, ComponentKind, Netlist,
        compare::{ByteBudget, MAX_REPORT_BYTES, MAX_REPORT_ROWS},
    },
    schematic::fields::{Metadata, STANDARD},
};

/// The report tag of the JSON output. It names a report, not a saved document format.
pub const FORMAT: &str = "pcbcraft-schematic-diff/1";

/// Explanation attached to an ambiguous same-ID match.
const AMBIGUOUS_REASON: &str = "same component ID, but both reference and symbol differ";

const DIVERGENCE_REASON: &str = "same component ID, but reference or symbol differs and allocation watermarks suggest divergence";
const LIMIT_ERROR: &str = "Schematic diff report exceeds its size limit (16 MiB or 16,384 entries).";

/// Each section is in component ID order.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Diff {
    format: &'static str,
    pub parts: Vec<PartRow>,
    pub ambiguous: Vec<PartRow>,
    pub possible_divergence: bool,
    pub connections: Vec<ConnectionRow>,
    pub net_ties: Vec<NetTie>,
}

/// One part added or removed, one property changed on a matched part, or a matched pair that
/// may be two different parts.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PartRow {
    Added {
        component: String,
        reference: String,
        value: String,
        /// A removed component with the same reference and symbol, which may be the same part.
        #[serde(skip_serializing_if = "Option::is_none")]
        possible_match: Option<String>,
    },
    Removed {
        component: String,
        reference: String,
        value: String,
        /// An added component with the same reference and symbol, which may be the same part.
        #[serde(skip_serializing_if = "Option::is_none")]
        possible_match: Option<String>,
    },
    Changed {
        component: String,
        /// The reference in the new version.
        reference: String,
        /// A stable property key: `reference`, `value`, `kind`, `symbol`, `unit:<unit>`,
        /// `field:<field ID>`, `field_name:<field ID>` or `attribute:<attribute>`.
        property: String,
        /// The property's display name, as the text report shows it.
        label: String,
        /// Null when the property is absent on that side.
        old: Option<String>,
        new: Option<String>,
    },
    /// The two versions may have given the same ID to different parts.
    Ambiguous {
        component: String,
        /// Why the two same-ID parts were not merged as edits.
        reason: String,
        old: Identity,
        new: Identity,
    },
}

/// How a part of an ambiguous pair appears in one version.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Identity {
    pub reference: String,
    /// The symbol as `library/id@revision`.
    pub symbol: String,
    pub pins: Vec<String>,
}

impl Diff {
    /// Serialize the report as one JSON value.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Render one line per row, or a single line saying that nothing differs.
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        if self.possible_divergence {
            text.push_str("Allocation watermarks suggest possible divergence.\n");
        }
        if self.parts.is_empty() && self.ambiguous.is_empty() && self.connections.is_empty() && self.net_ties.is_empty() {
            text.push_str("No differences.\n");
        }
        // Ordinary part rows, then their pin connection rows, then one Ambiguous matches section
        // holding the ambiguous parts and the tied net pairings.
        for (index, row) in self.parts.iter().chain(&self.ambiguous).enumerate() {
            if index == self.parts.len() {
                self.write_connections(&mut text);
                text.push_str("Ambiguous matches:\n");
            }
            let (kind, reference, component, detail) = match row {
                PartRow::Added { component, reference, value, possible_match } => {
                    ("Added", reference.as_str(), component, with_match(value, possible_match.as_deref()))
                }
                PartRow::Removed { component, reference, value, possible_match } => {
                    ("Removed", reference.as_str(), component, with_match(value, possible_match.as_deref()))
                }
                PartRow::Changed { component, reference, label, old, new, .. } => {
                    ("Changed", reference.as_str(), component, format!("{label}: {} -> {}", shown(old.as_deref()), shown(new.as_deref())))
                }
                PartRow::Ambiguous { component, reason, old, new } => (
                    "Ambiguous",
                    "",
                    component,
                    format!(
                        "old: {} ({})  new: {} ({}); {reason}\n  old pins: {}\n  new pins: {}",
                        old.reference,
                        old.symbol,
                        new.reference,
                        new.symbol,
                        old.pins.join(", "),
                        new.pins.join(", ")
                    ),
                ),
            };
            if detail.is_empty() {
                text.push_str(format!("{kind:<10} {reference:<8} {component}").trim_end());
            } else {
                text.push_str(&format!("{kind:<10} {reference:<8} {component:<14} {detail}"));
            }
            text.push('\n');
        }
        if self.ambiguous.is_empty() {
            self.write_connections(&mut text);
            if !self.net_ties.is_empty() {
                text.push_str("Ambiguous matches:\n");
            }
        }
        self.write_ties(&mut text);
        text
    }
}

/// Show an absent property as unquoted `(none)`, and quote empty, whitespace-padded,
/// sentinel or quote/backslash-containing present values so distinct saved values stay distinct.
fn shown(value: Option<&str>) -> Cow<'_, str> {
    match value {
        None => Cow::Borrowed("(none)"),
        Some(text) if text.is_empty() || text.trim() != text || text == "(none)" || text.contains('"') || text.contains('\\') => {
            Cow::Owned(format!("{text:?}"))
        }
        Some(text) => Cow::Borrowed(text),
    }
}

/// Append the possible counterpart of an added or removed part to its value.
fn with_match(value: &str, possible_match: Option<&str>) -> String {
    match possible_match {
        Some(other) => format!("{value}  possible match: {other}"),
        None => value.to_owned(),
    }
}

/// Compare the parts of two versions of the same project and report additions, removals,
/// property changes, pin connections and ambiguous pairs. Positions and drawing are not compared. Both
/// projects are only read. Versions of different projects are refused. Pass decoded
/// snapshots before opening upgrades so only saved watermarks signal divergence.
pub fn compare(old: &Project, new: &Project) -> Result<Diff, String> {
    if old.id() != new.id() {
        return Err("the two files are not versions of the same project (their project IDs differ)".into());
    }
    let mut before = old.netlist()?.netlist;
    let mut after = new.netlist()?.netlist;
    let old_side = Side::read(old, &before)?;
    let new_side = Side::read(new, &after)?;
    let mut diff = diff_sides(&old_side, &new_side, possible_divergence(old, new))?;
    diff.compare_connections(&mut before, &mut after)?;
    Ok(diff)
}

/// Only reciprocal gaps in already allocated ID ranges suggest separate histories.
fn possible_divergence(old: &Project, new: &Project) -> bool {
    let (Some(old_mark), Some(new_mark)) = (old.numeric_id_high_water, new.numeric_id_high_water) else { return false };
    let keys = |project: &Project| {
        project.object_keys().filter(|(kind, _)| matches!(kind, Kind::PartInstance | Kind::Symbol | Kind::Wire)).collect::<BTreeSet<_>>()
    };
    let (a, b) = (keys(old), keys(new));
    a.difference(&b).any(|&(_, id)| id <= new_mark) && b.difference(&a).any(|&(_, id)| id <= old_mark)
}

/// Compare two already-read project sides. Kept separate from [`Side::read`] so the matching
/// and indexing logic can be exercised directly at large part counts.
fn diff_sides(old_side: &Side, new_side: &Side, possible_divergence: bool) -> Result<Diff, String> {
    let mut diff =
        Diff { format: FORMAT, parts: Vec::new(), ambiguous: Vec::new(), possible_divergence, connections: Vec::new(), net_ties: Vec::new() };
    // Charge the JSON envelope and CLI newline, then each escaped row and its separator.
    let mut bytes = ByteBudget(MAX_REPORT_BYTES - 1);
    serde_json::to_writer(&mut bytes, &diff).map_err(|_| LIMIT_ERROR)?;
    let mut rows = Vec::<(u64, PartRow)>::new();
    let mut push = |ordinal, row| -> Result<(), String> {
        if rows.len() + diff.ambiguous.len() >= MAX_REPORT_ROWS {
            return Err(LIMIT_ERROR.into());
        }
        let ambiguous = matches!(row, PartRow::Ambiguous { .. });
        let separator = if ambiguous { !diff.ambiguous.is_empty() } else { !rows.is_empty() };
        bytes.0 = bytes.0.checked_sub(usize::from(separator)).ok_or(LIMIT_ERROR)?;
        serde_json::to_writer(&mut bytes, &row).map_err(|_| LIMIT_ERROR)?;
        if ambiguous {
            diff.ambiguous.push(row);
        } else {
            rows.push((ordinal, row));
        }
        Ok(())
    };
    let mut changes = Vec::new();
    let mut removed = Vec::new();
    let mut added = Vec::new();
    for (ordinal, before) in &old_side.parts {
        match new_side.parts.get(ordinal) {
            None => removed.push(*ordinal),
            Some(after) => {
                compare_part(old_side, before, new_side, after, possible_divergence, &mut |row| changes.push(row));
                for row in changes.drain(..) {
                    push(*ordinal, row)?;
                }
            }
        }
    }
    added.extend(new_side.parts.keys().filter(|ordinal| !old_side.parts.contains_key(*ordinal)).copied());
    // A removed and an added part with the same reference and symbol stay separate rows; each
    // names the first such counterpart in component ID order, indexed once to avoid O(n^2) scans.
    let added_by_identity = first_by_identity(&added, new_side);
    let removed_by_identity = first_by_identity(&removed, old_side);
    for ordinal in &removed {
        let part = &old_side.parts[ordinal];
        let possible_match = added_by_identity.get(&identity_key(&part.netlist)).map(|&id| id.to_owned());
        push(
            *ordinal,
            PartRow::Removed {
                component: part.netlist.id.clone(),
                reference: part.netlist.reference.clone(),
                value: part.netlist.value.clone(),
                possible_match,
            },
        )?;
    }
    for ordinal in &added {
        let part = &new_side.parts[ordinal];
        let possible_match = removed_by_identity.get(&identity_key(&part.netlist)).map(|&id| id.to_owned());
        push(
            *ordinal,
            PartRow::Added {
                component: part.netlist.id.clone(),
                reference: part.netlist.reference.clone(),
                value: part.netlist.value.clone(),
                possible_match,
            },
        )?;
    }
    // Rows of one component keep their property order; components appear in ID order.
    rows.sort_by_key(|(ordinal, _)| *ordinal);
    diff.parts = rows.into_iter().map(|(_, row)| row).collect();
    if diff.to_text().len() > MAX_REPORT_BYTES {
        return Err(LIMIT_ERROR.into());
    }
    Ok(diff)
}

/// One version's parts, with the sheet names that unit rows display.
struct Side<'a> {
    parts: BTreeMap<u64, Part<'a>>,
    sheets: BTreeMap<Uuid, &'a str>,
}

/// A part as both the netlist export and its stored component metadata see it.
struct Part<'a> {
    netlist: Component,
    metadata: &'a Metadata,
}

impl Part<'_> {
    /// The symbol as `library/id@revision`.
    fn symbol(&self) -> String {
        let definition = &self.netlist.definition;
        format!("{}/{}@{}", definition.library, definition.id, definition.revision)
    }
}

impl<'a> Side<'a> {
    /// Export the components once and pair each with its stored metadata.
    fn read(project: &'a Project, export: &Netlist) -> Result<Self, String> {
        let mut by_id: BTreeMap<_, _> = export.components.iter().map(|c| (c.id.as_str(), c)).collect();
        let mut parts = BTreeMap::new();
        for instance in project.components() {
            let netlist = by_id.remove(instance.id().as_str()).ok_or("a component is missing from the netlist export")?.clone();
            parts.insert(instance.ordinal, Part { netlist, metadata: &instance.metadata });
        }
        let sheets = project.sheets().map(|sheet| (sheet.target.id(), sheet.name)).collect();
        Ok(Self { parts, sheets })
    }

    /// Render a unit's placement, including the sheet ID when the name is ambiguous.
    fn show_placement(&self, place: Option<(Uuid, &str)>, show_id: bool) -> Option<String> {
        place.map(|(sheet, symbol)| {
            let name = self.sheets.get(&sheet).copied().unwrap_or("?");
            if show_id { format!("{name} [{sheet}] / {symbol}") } else { format!("{name} / {symbol}") }
        })
    }
}

/// A part can place each unit at most once. Compare its stored IDs, not its display label.
fn unit_placement<'a>(part: &'a Component, unit: &str) -> Option<(Uuid, &'a str)> {
    part.units.iter().find(|entry| entry.unit == unit).map(|entry| (entry.sheet, entry.symbol.as_str()))
}

/// Report changes only if the identity match is sufficiently certain.
fn compare_part(old_side: &Side, old: &Part, new_side: &Side, new: &Part, diverged: bool, push: &mut dyn FnMut(PartRow)) {
    let component = &new.netlist.id;
    let (a, b) = (&old.netlist, &new.netlist);
    let reference_changed = a.reference != b.reference;
    let symbol_changed = a.definition != b.definition;
    if (reference_changed && symbol_changed) || (diverged && (reference_changed || symbol_changed)) {
        push(PartRow::Ambiguous {
            component: component.clone(),
            reason: if diverged { DIVERGENCE_REASON } else { AMBIGUOUS_REASON }.into(),
            old: Identity { reference: a.reference.clone(), symbol: old.symbol(), pins: a.terminals.iter().map(|t| t.terminal.clone()).collect() },
            new: Identity { reference: b.reference.clone(), symbol: new.symbol(), pins: b.terminals.iter().map(|t| t.terminal.clone()).collect() },
        });
        return;
    }
    let mut change = |property: String, label: String, before: Option<String>, after: Option<String>| {
        if before != after {
            push(PartRow::Changed { component: component.clone(), reference: b.reference.clone(), property, label, old: before, new: after });
        }
    };
    let kind = |kind: ComponentKind| Some(format!("{kind:?}").to_lowercase());
    change("reference".into(), "Reference".into(), Some(a.reference.clone()), Some(b.reference.clone()));
    change("value".into(), "Value".into(), Some(a.value.clone()), Some(b.value.clone()));
    change("kind".into(), "Kind".into(), kind(a.kind), kind(b.kind));
    change("symbol".into(), "Symbol".into(), Some(old.symbol()), Some(new.symbol()));
    let mut units: Vec<&str> = a.units.iter().chain(&b.units).map(|unit| unit.unit.as_str()).collect();
    units.sort_unstable();
    units.dedup();
    for unit in units {
        let (was, now) = (unit_placement(a, unit), unit_placement(b, unit));
        if was != now {
            let (mut before, mut after) = (old_side.show_placement(was, false), new_side.show_placement(now, false));
            if before == after {
                before = old_side.show_placement(was, true);
                after = new_side.show_placement(now, true);
            }
            change(format!("unit:{unit}"), format!("Unit {unit}"), before, after);
        }
    }
    let (before, after) = (old.metadata, new.metadata);
    let mut ids: Vec<&String> = before.fields.keys().chain(after.fields.keys()).collect();
    ids.sort_unstable();
    ids.dedup();
    for id in ids {
        let (x, y) = (before.fields.get(id), after.fields.get(id));
        let label = y.or(x).map_or_else(|| id.clone(), |field| field.name.clone());
        change(format!("field:{id}"), label, x.map(|field| field.value.clone()), y.map(|field| field.value.clone()));
        if let (Some(x), Some(y)) = (x, y) {
            change(
                format!("field_name:{id}"),
                format!("Name of field {}", standard_name(id).unwrap_or(id.as_str())),
                Some(x.name.clone()),
                Some(y.name.clone()),
            );
        }
    }
    let attributes = |metadata: &Metadata| {
        let a = &metadata.attributes;
        [
            ("do_not_populate", "Do not populate", a.do_not_populate),
            ("exclude_from_bom", "Exclude from BOM", a.exclude_from_bom),
            ("exclude_from_board", "Exclude from board", a.exclude_from_board),
            ("exclude_from_simulation", "Exclude from simulation", a.exclude_from_simulation),
            ("exclude_from_position_files", "Exclude from position files", a.exclude_from_position_files),
        ]
    };
    for ((key, label, x), (_, _, y)) in attributes(before).into_iter().zip(attributes(after)) {
        change(format!("attribute:{key}"), label.into(), Some(x.to_string()), Some(y.to_string()));
    }
}

/// Key a removed or added part by its reference and pinned symbol.
fn identity_key(part: &Component) -> (&str, &str, &str, u32) {
    (&part.reference, &part.definition.library, &part.definition.id, part.definition.revision)
}

/// Map each `(reference, symbol)` key to the first component ID in ascending ordinal order.
fn first_by_identity<'a>(ordinals: &[u64], side: &'a Side<'a>) -> BTreeMap<(&'a str, &'a str, &'a str, u32), &'a str> {
    let mut index = BTreeMap::new();
    for ordinal in ordinals {
        let part = &side.parts[ordinal].netlist;
        index.entry(identity_key(part)).or_insert(part.id.as_str());
    }
    index
}

/// The default display name of a standard field ID.
fn standard_name(id: &str) -> Option<&'static str> {
    STANDARD.iter().find(|(key, _)| *key == id).map(|(_, name)| *name)
}

#[cfg(test)]
mod tests;
