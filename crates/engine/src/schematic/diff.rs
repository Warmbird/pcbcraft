//! Read-only comparison of parts, part properties and pin-to-net connections in two versions
//! of one project.
//!
//! Parts are matched by component ID (`component-N`), and nets are paired by persistent net ID
//! and member pins rather than by net name. The comparison reads two decoded projects, writes
//! nothing and stores nothing new.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, VecDeque},
};

use serde::Serialize;
use uuid::Uuid;

use crate::{
    Project,
    netlist::{Component, ComponentKind, Net},
    schematic::fields::{Metadata, STANDARD},
};

/// The report tag of the JSON output. It names a report, not a saved document format.
pub const FORMAT: &str = "pcbcraft-schematic-diff/1";

/// Explanation attached to an ambiguous same-ID match.
const AMBIGUOUS_REASON: &str = "same component ID, but both reference and symbol differ";

/// Every part and pin-to-net difference between an old and a new version, in component ID order.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Diff {
    format: &'static str,
    pub parts: Vec<PartRow>,
    pub connections: Vec<ConnectionRow>,
}

/// One pin whose net membership changed between the old and new versions.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ConnectionRow {
    pub component: String,
    /// The reference in the new version.
    pub reference: String,
    /// The logical terminal number, as the netlist exports it.
    pub terminal: String,
    /// The net's display name in the old version, or null when unconnected or unplaced.
    pub old: Option<String>,
    /// The net's display name in the new version, or null when unconnected or unplaced.
    pub new: Option<String>,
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
    /// Same component ID, but both the reference and the symbol differ: the two versions may
    /// have given the same ID to different parts, so the pair is listed and not merged.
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
}

impl Diff {
    /// Serialize the report as one JSON value.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Render one line per row, or a single line saying that nothing differs.
    pub fn to_text(&self) -> String {
        if self.parts.is_empty() && self.connections.is_empty() {
            return "No differences.\n".into();
        }
        let mut text = String::new();
        for row in &self.parts {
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
                    format!("old: {} ({})  new: {} ({}); {reason}", old.reference, old.symbol, new.reference, new.symbol),
                ),
            };
            let line = format!("{kind:<10} {reference:<8} {component:<14} {detail}");
            text.push_str(line.trim_end());
            text.push('\n');
        }
        for row in &self.connections {
            let detail = format!("Pin {}: {} -> {}", row.terminal, shown_net(row.old.as_deref()), shown_net(row.new.as_deref()));
            let line = format!("{:<10} {:<8} {:<14} {detail}", "Connection", row.reference.as_str(), row.component);
            text.push_str(line.trim_end());
            text.push('\n');
        }
        text
    }
}

/// Show an absent property as `(none)`.
fn shown(value: Option<&str>) -> &str {
    value.unwrap_or("(none)")
}

/// Show an unconnected or unplaced pin's net as `(unconnected)`.
fn shown_net(value: Option<&str>) -> &str {
    value.unwrap_or("(unconnected)")
}

/// Append the possible counterpart of an added or removed part to its value.
fn with_match(value: &str, possible_match: Option<&str>) -> String {
    match possible_match {
        Some(other) => format!("{value}  possible match: {other}"),
        None => value.to_owned(),
    }
}

/// Compare the parts and pin-to-net connections of two versions of the same project and report
/// additions, removals, property changes, ambiguous pairs and pin net-membership changes.
/// Positions and drawing are not compared. Both projects are only read. Versions of different
/// projects are refused.
pub fn compare(old: &Project, new: &Project) -> Result<Diff, String> {
    if old.id() != new.id() {
        return Err("the two files are not versions of the same project (their project IDs differ)".into());
    }
    let old_side = Side::read(old)?;
    let new_side = Side::read(new)?;
    Ok(diff_sides(&old_side, &new_side))
}

/// Compare two already-read project sides. Kept separate from [`Side::read`] so the matching
/// and indexing logic can be exercised directly at large part and net counts.
fn diff_sides(old_side: &Side, new_side: &Side) -> Diff {
    let mut rows = Vec::<(u64, PartRow)>::new();
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let mut matched = Vec::new();
    for (ordinal, before) in &old_side.parts {
        match new_side.parts.get(ordinal) {
            None => removed.push(*ordinal),
            Some(after) => {
                if !is_ambiguous(&before.netlist, &after.netlist) {
                    matched.push(*ordinal);
                }
                compare_part(old_side, before, new_side, after, &mut |row: PartRow| rows.push((*ordinal, row)));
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
        rows.push((
            *ordinal,
            PartRow::Removed {
                component: part.netlist.id.clone(),
                reference: part.netlist.reference.clone(),
                value: part.netlist.value.clone(),
                possible_match,
            },
        ));
    }
    for ordinal in &added {
        let part = &new_side.parts[ordinal];
        let possible_match = removed_by_identity.get(&identity_key(&part.netlist)).map(|&id| id.to_owned());
        rows.push((
            *ordinal,
            PartRow::Added {
                component: part.netlist.id.clone(),
                reference: part.netlist.reference.clone(),
                value: part.netlist.value.clone(),
                possible_match,
            },
        ));
    }
    // Rows of one component keep their property order; components appear in ID order.
    rows.sort_by_key(|(ordinal, _)| *ordinal);
    let connections = compare_connections(old_side, new_side, &matched);
    Diff { format: FORMAT, parts: rows.into_iter().map(|(_, row)| row).collect(), connections }
}

/// One version's parts, nets and sheet names, read once from its netlist export.
struct Side<'a> {
    parts: BTreeMap<u64, Part<'a>>,
    nets: Vec<Net>,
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
    fn read(project: &'a Project) -> Result<Self, String> {
        let export = project.netlist()?;
        let mut by_id: BTreeMap<String, Component> = export.netlist.components.into_iter().map(|c| (c.id.clone(), c)).collect();
        let mut parts = BTreeMap::new();
        for instance in project.components() {
            let netlist = by_id.remove(&instance.id()).ok_or("a component is missing from the netlist export")?;
            parts.insert(instance.ordinal, Part { netlist, metadata: &instance.metadata });
        }
        let sheets = project.sheets().map(|sheet| (sheet.target.id(), sheet.name)).collect();
        Ok(Self { parts, nets: export.netlist.nets, sheets })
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

/// Whether two same-ID parts differ in both reference and symbol and must stay unmerged.
fn is_ambiguous(old: &Component, new: &Component) -> bool {
    old.reference != new.reference && old.definition != new.definition
}

/// Report each changed property of a matched pair, or the pair as ambiguous when both its
/// reference and its symbol differ.
fn compare_part(old_side: &Side, old: &Part, new_side: &Side, new: &Part, push: &mut dyn FnMut(PartRow)) {
    let component = &new.netlist.id;
    let (a, b) = (&old.netlist, &new.netlist);
    if is_ambiguous(a, b) {
        push(PartRow::Ambiguous {
            component: component.clone(),
            reason: AMBIGUOUS_REASON.into(),
            old: Identity { reference: a.reference.clone(), symbol: old.symbol() },
            new: Identity { reference: b.reference.clone(), symbol: new.symbol() },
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

type TerminalKey<'a> = (&'a str, &'a str);

/// Map each connected terminal to its net index on one side.
fn net_places(nets: &[Net]) -> BTreeMap<TerminalKey<'_>, usize> {
    let mut places = BTreeMap::new();
    for (index, net) in nets.iter().enumerate() {
        for terminal in &net.terminals {
            places.entry((terminal.part.as_str(), terminal.terminal.as_str())).or_insert(index);
        }
    }
    places
}

/// Sorted, deduplicated terminals of `net` belonging to non-ambiguous matched parts.
fn comparable_members<'a>(net: &'a Net, comparable: &BTreeSet<&str>) -> Vec<TerminalKey<'a>> {
    let mut members: Vec<TerminalKey<'a>> = net
        .terminals
        .iter()
        .filter(|terminal| comparable.contains(terminal.part.as_str()))
        .map(|terminal| (terminal.part.as_str(), terminal.terminal.as_str()))
        .collect();
    members.sort_unstable();
    members.dedup();
    members
}

/// Pair each old net with at most one new net, never by name alone:
/// 1. Equal persistent net ID (`Net::id`).
/// 2. Identical non-empty set of comparable member terminals.
/// 3. Greedily by most shared comparable terminals, breaking ties by smallest union size,
///    then by matching display name, then by earlier old and new net index.
fn pair_nets(old_nets: &[Net], new_nets: &[Net], new_places: &BTreeMap<TerminalKey<'_>, usize>, comparable: &BTreeSet<&str>) -> Vec<Option<usize>> {
    let mut pairs = vec![None; old_nets.len()];
    let mut taken = vec![false; new_nets.len()];

    // 1. Persistent net UUIDs.
    let mut new_by_id = BTreeMap::new();
    for (index, net) in new_nets.iter().enumerate() {
        if let Some(id) = net.id {
            new_by_id.entry(id).or_insert(index);
        }
    }
    for (pair, net) in pairs.iter_mut().zip(old_nets) {
        if let Some(&new_index) = net.id.and_then(|id| new_by_id.get(&id))
            && let Some(slot) = taken.get_mut(new_index)
            && !*slot
        {
            *pair = Some(new_index);
            *slot = true;
        }
    }

    // 2. Identical non-empty comparable member terminal sets.
    let old_members: Vec<Vec<TerminalKey<'_>>> = old_nets
        .iter()
        .enumerate()
        .map(|(index, net)| if pairs.get(index).copied().flatten().is_none() { comparable_members(net, comparable) } else { Vec::new() })
        .collect();
    let new_members: Vec<Vec<TerminalKey<'_>>> = new_nets
        .iter()
        .enumerate()
        .map(|(index, net)| if !taken.get(index).copied().unwrap_or(true) { comparable_members(net, comparable) } else { Vec::new() })
        .collect();
    let mut by_members = BTreeMap::<&[TerminalKey<'_>], VecDeque<usize>>::new();
    for (index, members) in new_members.iter().enumerate() {
        if !members.is_empty() && !taken.get(index).copied().unwrap_or(true) {
            by_members.entry(members.as_slice()).or_default().push_back(index);
        }
    }
    for (old_index, members) in old_members.iter().enumerate() {
        if members.is_empty() || pairs.get(old_index).copied().flatten().is_some() {
            continue;
        }
        if let Some(new_index) = by_members.get_mut(members.as_slice()).and_then(VecDeque::pop_front)
            && let Some(slot) = taken.get_mut(new_index)
            && !*slot
            && let Some(pair) = pairs.get_mut(old_index)
        {
            *pair = Some(new_index);
            *slot = true;
        }
    }

    // 3. Greedy maximum overlap over comparable terminals, indexed via `new_places`.
    let mut overlaps = Vec::new();
    for (old_index, members) in old_members.iter().enumerate() {
        if members.is_empty() || pairs.get(old_index).copied().flatten().is_some() {
            continue;
        }
        let mut shared = BTreeMap::<usize, usize>::new();
        for key in members {
            if let Some(&new_index) = new_places.get(key)
                && !taken.get(new_index).copied().unwrap_or(true)
            {
                *shared.entry(new_index).or_default() += 1;
            }
        }
        let old_size = members.len();
        let old_name = old_nets.get(old_index).map(|net| net.name.as_str()).unwrap_or_default();
        for (new_index, count) in shared {
            let new_size = new_members.get(new_index).map_or(0, Vec::len);
            let union = old_size.saturating_add(new_size).saturating_sub(count);
            let name_differs = new_nets.get(new_index).is_none_or(|net| net.name.as_str() != old_name);
            overlaps.push((Reverse(count), union, name_differs, old_index, new_index));
        }
    }
    overlaps.sort_unstable();
    for (_, _, _, old_index, new_index) in overlaps {
        if pairs.get(old_index).copied().flatten().is_none()
            && !taken.get(new_index).copied().unwrap_or(true)
            && let (Some(pair), Some(slot)) = (pairs.get_mut(old_index), taken.get_mut(new_index))
        {
            *pair = Some(new_index);
            *slot = true;
        }
    }
    pairs
}

/// Format a net's display name, disambiguating with its persistent ID or side-qualified net
/// ordinal when two distinct unpaired nets share the same display text.
fn show_net(net: &Net, index: usize, side: &str, disambiguate: bool) -> String {
    if !disambiguate {
        return net.name.clone();
    }
    match net.id {
        Some(id) => format!("{} [{id}]", net.name),
        None => format!("{} [{side} net #{}]", net.name, index + 1),
    }
}

/// Compare pin-to-net membership for every non-ambiguous matched part, in ascending component
/// ID order and native terminal order.
fn compare_connections(old_side: &Side, new_side: &Side, matched: &[u64]) -> Vec<ConnectionRow> {
    if matched.is_empty() {
        return Vec::new();
    }
    let comparable: BTreeSet<&str> = matched.iter().filter_map(|ordinal| new_side.parts.get(ordinal).map(|part| part.netlist.id.as_str())).collect();
    let old_places = net_places(&old_side.nets);
    let new_places = net_places(&new_side.nets);
    let pairs = pair_nets(&old_side.nets, &new_side.nets, &new_places, &comparable);

    let mut rows = Vec::new();
    for ordinal in matched {
        let (Some(old_part), Some(new_part)) = (old_side.parts.get(ordinal), new_side.parts.get(ordinal)) else {
            continue;
        };
        let component = new_part.netlist.id.as_str();
        let mut seen = BTreeSet::new();
        let mut terminals: Vec<&str> = Vec::new();
        for terminal in &new_part.netlist.terminals {
            if seen.insert(terminal.terminal.as_str()) {
                terminals.push(terminal.terminal.as_str());
            }
        }
        for terminal in &old_part.netlist.terminals {
            if seen.insert(terminal.terminal.as_str()) {
                terminals.push(terminal.terminal.as_str());
            }
        }
        for terminal in terminals {
            let key = (component, terminal);
            let old_net = old_places.get(&key).copied();
            let new_net = new_places.get(&key).copied();
            let same = match (old_net, new_net) {
                (None, None) => true,
                (Some(old_index), Some(new_index)) => pairs.get(old_index).copied().flatten() == Some(new_index),
                _ => false,
            };
            if !same {
                let mut old_name = old_net.and_then(|index| old_side.nets.get(index).map(|net| show_net(net, index, "old", false)));
                let mut new_name = new_net.and_then(|index| new_side.nets.get(index).map(|net| show_net(net, index, "new", false)));
                if old_name == new_name {
                    old_name = old_net.and_then(|index| old_side.nets.get(index).map(|net| show_net(net, index, "old", true)));
                    new_name = new_net.and_then(|index| new_side.nets.get(index).map(|net| show_net(net, index, "new", true)));
                }
                rows.push(ConnectionRow {
                    component: new_part.netlist.id.clone(),
                    reference: new_part.netlist.reference.clone(),
                    terminal: terminal.to_owned(),
                    old: old_name,
                    new: new_name,
                });
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests;
