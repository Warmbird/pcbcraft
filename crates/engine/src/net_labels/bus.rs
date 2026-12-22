//! Vector and group bus labels: one label that names an ordered set of member nets.
//!
//! Two bus grammars are accepted:
//! - **Vector bus** `PREFIX[FIRST..LAST]`, for example `D[0..7]`:
//!   - `PREFIX` has at least one character, contains no brackets, whitespace or control
//!     characters, and does not end in a decimal digit (so `A1[0..3]` cannot be confused with
//!     `A[10..13]`);
//!   - `FIRST` and `LAST` are whole numbers from 0 to 9999, written in decimal without a sign or
//!     leading zeros;
//!   - the range runs in written order, ascending (`D[0..7]`) or descending (`D[7..0]`), and
//!     holds from 2 to [`MAX_WIDTH`] members;
//!   - nothing follows the closing bracket.
//! - **Group bus** `GROUP{ITEM1 ITEM2 ...}`, for example `USB{DP DM}` or `DATA{D[0..3] CLK}`:
//!   - `GROUP` has at least one character and contains no braces, brackets, dots, whitespace or
//!     control characters;
//!   - the body inside `{...}` is non-empty, contains no nested braces, and separates items with
//!     single ASCII spaces;
//!   - each item is either a plain member name or a vector `PREFIX[FIRST..LAST]` whose prefix
//!     obeys the same member-character rules (no braces, brackets, dots, whitespace or control
//!     characters);
//!   - expanded local member names are unique within the group and total from 1 to [`MAX_WIDTH`]
//!     members; each member qualifies as `GROUP.<member>` on the parent side and `<member>` inside
//!     a child sheet.
//!
//! The meaning comes from the label's `bus` style (or `bus: true` on a hierarchical label), never
//! from its spelling alone: an ordinary local, global or hierarchical label named `D[0..7]` or
//! `USB{DP DM}` still names one net with that literal name.
use super::*;

/// Sheet-scoped query for one bus net label.
pub const INSPECT: &str = "schematic.inspect_bus_members";

/// Sheet-scoped query for one hierarchical bus label or parent bus sheet pin.
pub const INSPECT_ENTRY: &str = "schematic.inspect_bus_entry";

/// Most members one bus label may carry.
pub const MAX_WIDTH: usize = 64;
/// Largest range index; four decimal digits keep member names short.
const MAX_INDEX: u32 = 9999;

/// One expanded member of a vector or group bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusMember {
    /// Member name inside a child sheet (for example `DP` or `D0`).
    pub local: String,
    /// Member name on the sheet that carries the bus label (for example `USB.DP` or `D0`).
    pub qualified: String,
}

/// Parsed structure of a vector or group bus name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedBus {
    /// Group prefix for `GROUP{...}` buses, or `None` for plain vector buses.
    pub group: Option<String>,
    /// Vector prefix for plain `PREFIX[FIRST..LAST]` buses, or `None` for group buses.
    pub vector_prefix: Option<String>,
    /// Expanded members in written order.
    pub members: Vec<BusMember>,
}

/// One active cross-sheet member link through a bus sheet entry.
pub(crate) struct BusBridge {
    pub parent_sheet: uuid::Uuid,
    pub child_sheet: uuid::Uuid,
    pub parent_name: String,
    pub child_name: String,
}

/// Parse a vector or group bus name. A terminal `]` preserves vector spelling from
/// versions that allowed braces in vector prefixes; a complete group ends with `}`.
pub fn parse(name: &str) -> Result<ParsedBus, String> {
    if name.ends_with(']') || !name.contains(['{', '}']) { parse_vector(name) } else { parse_group(name) }
}

/// Expand a bus name into its qualified member names in written order, or explain why it is not a
/// bus.
pub fn members(name: &str) -> Result<Vec<String>, String> {
    Ok(parse(name)?.members.into_iter().map(|member| member.qualified).collect())
}

/// Parse a vector bus `PREFIX[FIRST..LAST]`.
fn parse_vector(name: &str) -> Result<ParsedBus, String> {
    let (prefix, rest) =
        name.split_once('[').ok_or("a bus name has the form PREFIX[FIRST..LAST] or GROUP{ITEM1 ITEM2}, for example D[0..7] or USB{DP DM}")?;
    let range = rest.strip_suffix(']').ok_or("a bus name ends with its closing bracket, as in D[0..7]")?;
    if prefix.is_empty() {
        return Err("a bus name needs a prefix before the bracket, as in D[0..7]".into());
    }
    if prefix.chars().any(|c| c == ']' || c.is_whitespace() || c.is_control()) {
        return Err("a bus prefix cannot contain brackets, whitespace or control characters".into());
    }
    if prefix.ends_with(|c: char| c.is_ascii_digit()) {
        return Err("a bus prefix cannot end in a digit, because its member names would be ambiguous".into());
    }
    let (first, last) = range.split_once("..").ok_or("a bus range is written FIRST..LAST, as in [0..7]")?;
    let (first, last) = (index(first)?, index(last)?);
    let span = first.abs_diff(last);
    if span < 1 {
        return Err("a bus needs at least two members".into());
    }
    if span as usize >= MAX_WIDTH {
        return Err(format!("a bus carries at most {MAX_WIDTH} members"));
    }
    let members = (0..=span)
        .map(|step| if first <= last { first + step } else { first - step })
        .map(|i| {
            let member = format!("{prefix}{i}");
            BusMember { local: member.clone(), qualified: member }
        })
        .collect();
    Ok(ParsedBus { group: None, vector_prefix: Some(prefix.to_owned()), members })
}

/// Parse a group bus `GROUP{ITEM1 ITEM2 ...}` with optional nested vector items.
fn parse_group(name: &str) -> Result<ParsedBus, String> {
    let (group, rest) = name.split_once('{').ok_or("a bus group has the form GROUP{ITEM1 ITEM2}, for example USB{DP DM}")?;
    let body = rest.strip_suffix('}').ok_or("a bus group ends with its closing brace, as in USB{DP DM}")?;
    if group.is_empty() {
        return Err("a bus group needs a name before the brace, as in USB{DP DM}".into());
    }
    if group.chars().any(bad_group_char) {
        return Err("a bus group name cannot contain braces, brackets, dots, whitespace or control characters".into());
    }
    if body.is_empty() {
        return Err("a bus group needs at least one member inside the braces, as in USB{DP DM}".into());
    }
    if body.contains('{') || body.contains('}') {
        return Err("a bus group cannot nest braces".into());
    }
    if body.starts_with(' ') || body.ends_with(' ') || body.contains("  ") || body.chars().any(|c| c != ' ' && (c.is_whitespace() || c.is_control()))
    {
        return Err("a bus group separates members with single spaces".into());
    }
    let mut members = Vec::new();
    let mut seen = BTreeSet::new();
    for token in body.split(' ') {
        if token.contains('[') || token.contains(']') {
            let vector = parse_vector(token)?;
            if vector.vector_prefix.as_deref().is_some_and(|prefix| prefix.chars().any(bad_group_char)) {
                return Err("a bus group member cannot contain braces, brackets, dots, whitespace or control characters".into());
            }
            for item in vector.members {
                if !seen.insert(item.local.clone()) {
                    return Err(format!("a bus group cannot repeat member {}", item.local));
                }
                if members.len() >= MAX_WIDTH {
                    return Err(format!("a bus carries at most {MAX_WIDTH} members"));
                }
                let qualified = format!("{group}.{}", item.local);
                members.push(BusMember { local: item.local, qualified });
            }
        } else {
            if token.is_empty() || token.chars().any(bad_group_char) {
                return Err("a bus group member cannot contain braces, brackets, dots, whitespace or control characters".into());
            }
            if !seen.insert(token.to_owned()) {
                return Err(format!("a bus group cannot repeat member {token}"));
            }
            if members.len() >= MAX_WIDTH {
                return Err(format!("a bus carries at most {MAX_WIDTH} members"));
            }
            members.push(BusMember { local: token.to_owned(), qualified: format!("{group}.{token}") });
        }
    }
    Ok(ParsedBus { group: Some(group.to_owned()), vector_prefix: None, members })
}

/// Characters disallowed in a group bus name, plain member name or nested vector prefix.
fn bad_group_char(c: char) -> bool {
    matches!(c, '{' | '}' | '[' | ']' | '.') || c.is_whitespace() || c.is_control()
}

/// Parse one range bound: 1–4 decimal digits, no sign and no leading zero.
fn index(text: &str) -> Result<u32, String> {
    let error = || format!("a bus index is a whole number from 0 to {MAX_INDEX} without leading zeros");
    if text.is_empty() || text.len() > 4 || !text.bytes().all(|b| b.is_ascii_digit()) || (text.len() > 1 && text.starts_with('0')) {
        return Err(error());
    }
    text.parse().map_err(|_| error())
}

/// Find parent bus net labels paired with a child bus sheet pin: first any bus label placed at
/// the pin itself; otherwise, if a drawn bus touches the pin, the bus labels lying on the drawn
/// bus group(s) touching it (an unlabeled drawn bus at the pin does not fall back to detached
/// labels elsewhere); otherwise any bus label on the parent sharing the same group or vector
/// prefix.
#[derive(Default)]
struct ParentBuses<'a> {
    buses: Vec<(&'a Label, ParsedBus)>,
    at: BTreeMap<(i64, i64), Vec<usize>>,
    group: BTreeMap<String, Vec<usize>>,
    vector: BTreeMap<String, Vec<usize>>,
    drawn_buses: &'a [crate::buses::Bus],
    drawn_groups: Vec<Vec<usize>>,
    drawn_group_labels: Vec<Vec<usize>>,
}

impl<'a> ParentBuses<'a> {
    fn new(parent: &'a Project) -> Self {
        let mut result = Self::from_labels(parent.net_labels());
        if !parent.buses().is_empty() {
            result.drawn_buses = parent.buses();
            result.drawn_groups = parent.bus_groups();
            result.drawn_group_labels = vec![Vec::new(); result.drawn_groups.len()];
            for (i, (label, _)) in result.buses.iter().enumerate() {
                for (g, group) in result.drawn_groups.iter().enumerate() {
                    if group.iter().any(|&bi| result.drawn_buses[bi].contains(label.at)) {
                        result.drawn_group_labels[g].push(i);
                    }
                }
            }
        }
        result
    }

    fn from_labels(labels: &'a [Label]) -> Self {
        let mut result = Self::default();
        for label in labels.iter().filter(|label| label.style == Style::Bus) {
            let Ok(bus) = parse(&label.name) else { continue };
            let i = result.buses.len();
            result.at.entry((label.at.x_nm, label.at.y_nm)).or_default().push(i);
            if let Some(name) = &bus.group {
                result.group.entry(name.clone()).or_default().push(i);
            }
            if let Some(name) = &bus.vector_prefix {
                result.vector.entry(name.clone()).or_default().push(i);
            }
            result.buses.push((label, bus));
        }
        result
    }

    fn paired(&self, at: Point, child: &ParsedBus) -> Vec<(&Label, &ParsedBus)> {
        if let Some(indices) = self.at.get(&(at.x_nm, at.y_nm)) {
            return indices.iter().map(|&i| (self.buses[i].0, &self.buses[i].1)).collect();
        }
        let mut touches_drawn = false;
        let mut drawn_indices = BTreeSet::new();
        for (g, group) in self.drawn_groups.iter().enumerate() {
            if group.iter().any(|&bi| self.drawn_buses[bi].contains(at)) {
                touches_drawn = true;
                drawn_indices.extend(self.drawn_group_labels[g].iter().copied());
            }
        }
        if touches_drawn {
            return drawn_indices.into_iter().map(|i| (self.buses[i].0, &self.buses[i].1)).collect();
        }
        child
            .group
            .as_ref()
            .and_then(|name| self.group.get(name))
            .or_else(|| child.vector_prefix.as_ref().and_then(|name| self.vector.get(name)))
            .into_iter()
            .flatten()
            .map(|&i| (self.buses[i].0, &self.buses[i].1))
            .collect()
    }
}

/// Collect distinct qualified parent candidates for each child-local member. Duplicate
/// declarations of the same parent name agree; different names make that member ambiguous.
fn parent_members(parent_buses: &[(&Label, &ParsedBus)], child_bus: &ParsedBus) -> BTreeMap<String, BTreeSet<String>> {
    if parent_buses.is_empty() {
        return child_bus.members.iter().map(|member| (member.local.clone(), BTreeSet::from([member.qualified.clone()]))).collect();
    }
    // Split declarations contribute positions in written order. Repeating a local name
    // adds a candidate at its existing position, not another slot. An empty set denotes
    // a member present on both sides but at incompatible positions.
    let mut positions = BTreeMap::new();
    let mut candidates = BTreeMap::<_, BTreeSet<_>>::new();
    for member in parent_buses.iter().flat_map(|(_, bus)| &bus.members) {
        let next = positions.len();
        let position = *positions.entry(&member.local).or_insert(next);
        let names = candidates.entry(member.local.clone()).or_default();
        if child_bus.members.get(position).is_some_and(|child| child.local == member.local) {
            names.insert(member.qualified.clone());
        }
    }
    candidates
}

/// Return the one agreed parent name, never an arbitrary choice from ambiguous candidates.
fn unique_parent(names: &BTreeSet<String>) -> Option<&str> {
    names.first().filter(|_| names.len() == 1).map(String::as_str)
}

/// Report missing members across a bus boundary and conflicting parent mappings.
fn pair_mismatches(parent_bus: &ParsedBus, child_bus: &ParsedBus, candidates: &BTreeMap<String, BTreeSet<String>>) -> Vec<(String, &'static str)> {
    let mut mismatches = Vec::new();
    for member in &parent_bus.members {
        if !child_bus.members.iter().any(|child| child.local == member.local) {
            mismatches.push((member.local.clone(), "missing_in_child"));
        } else if candidates.get(&member.local).is_some_and(BTreeSet::is_empty) {
            mismatches.push((member.local.clone(), "position_mismatch"));
        } else if candidates.get(&member.local).is_some_and(|names| names.len() > 1) {
            mismatches.push((member.local.clone(), "ambiguous_in_parent"));
        }
    }
    for member in &child_bus.members {
        if !candidates.contains_key(&member.local) {
            mismatches.push((member.local.clone(), "missing_in_parent"));
        }
    }
    mismatches
}

/// Report a boundary once even when several members differ. Multiple parent labels may
/// supply disjoint parts of the same group, so compare their combined mapping.
pub(crate) fn mismatched_ports(project: &Project, record_circuits: bool) -> BTreeMap<String, Vec<String>> {
    let mut mismatched = BTreeMap::new();
    for sheet in project.sheets() {
        let Some(parent) = project.for_sheet(sheet.target) else { continue };
        let index = std::cell::OnceCell::new();
        for block in parent.sheet_symbols() {
            for pin in parent.sheet_pins(block).filter(|pin| pin.label.bus) {
                let Ok(child) = parse(&pin.label.name) else { continue };
                let paired = index.get_or_init(|| ParentBuses::new(&parent)).paired(pin.at, &child);
                let candidates = parent_members(&paired, &child);
                if paired.iter().any(|(_, bus)| !pair_mismatches(bus, &child, &candidates).is_empty()) {
                    // Keep declarations in pairing order: first occurrences assign slots, and later
                    // occurrences can add conflicting qualified names. The filtered candidates alone
                    // lose the names and positions of members that did not match.
                    let declarations = mismatched.entry(format!("label-{}", pin.label.id)).or_insert_with(Vec::new);
                    if record_circuits {
                        declarations.extend(paired.iter().map(|(label, _)| label.name.clone()));
                    }
                }
            }
        }
    }
    mismatched
}

/// Parent-side bus declarations and unique bridged member names for bus sheet entries on one sheet.
#[derive(Default)]
pub(crate) struct SheetBusAnchors {
    pub paired_label_ids: BTreeSet<u64>,
    pub parent_names: BTreeSet<String>,
}

/// Collect parent bus label IDs and bridged parent member names paired with `blocks` on `parent`.
pub(crate) fn sheet_bus_anchors(parent: &Project, blocks: &[hierarchy::SheetSymbol]) -> SheetBusAnchors {
    let mut anchors = SheetBusAnchors::default();
    let index = std::cell::OnceCell::new();
    for block in blocks {
        for pin in parent.sheet_pins(block).filter(|pin| pin.label.bus) {
            let Ok(child_bus) = parse(&pin.label.name) else {
                continue;
            };
            let paired = index.get_or_init(|| ParentBuses::new(parent)).paired(pin.at, &child_bus);
            anchors.paired_label_ids.extend(paired.iter().map(|(label, _)| label.id));
            for candidates in parent_members(&paired, &child_bus).into_values() {
                if let Some(parent_name) = unique_parent(&candidates) {
                    anchors.parent_names.insert(parent_name.to_owned());
                }
            }
        }
    }
    anchors
}

/// Resolved parent member names for every bus sheet pin on `parent`: `(label_id, pin_at,
/// label_name, resolved_parent_members)`.
pub(crate) fn sheet_pin_bus_members(parent: &Project) -> Vec<(u64, Point, String, Vec<String>)> {
    let mut pins = Vec::new();
    let index = std::cell::OnceCell::new();
    for block in parent.sheet_symbols() {
        for pin in parent.sheet_pins(block).filter(|pin| pin.label.bus) {
            let Ok(child_bus) = parse(&pin.label.name) else {
                continue;
            };
            let paired = index.get_or_init(|| ParentBuses::new(parent)).paired(pin.at, &child_bus);
            let candidates = parent_members(&paired, &child_bus);
            let resolved = child_bus
                .members
                .iter()
                .filter_map(|member| candidates.get(&member.local).and_then(unique_parent).map(str::to_owned))
                .collect();
            pins.push((pin.label.id, pin.at, pin.label.name.clone(), resolved));
        }
    }
    pins
}

/// Collect `(child_sheet_id, child_local_name, unique_parent_name)` for each bus sheet pin on
/// `blocks` in deterministic sheet-symbol, pin and written member order.
pub(crate) fn sheet_bus_links(parent: &Project, blocks: &[hierarchy::SheetSymbol]) -> Vec<(uuid::Uuid, String, Option<String>)> {
    let mut links = Vec::new();
    let index = std::cell::OnceCell::new();
    for block in blocks {
        for pin in parent.sheet_pins(block).filter(|pin| pin.label.bus) {
            let Ok(child_bus) = parse(&pin.label.name) else {
                continue;
            };
            let paired = index.get_or_init(|| ParentBuses::new(parent)).paired(pin.at, &child_bus);
            let candidates = parent_members(&paired, &child_bus);
            for member in child_bus.members {
                let parent_name = candidates.get(&member.local).and_then(unique_parent).map(str::to_owned);
                links.push((block.child, member.local, parent_name));
            }
        }
    }
    links
}

/// Collect every active cross-sheet member link across all bus hierarchical labels in the project.
pub(crate) fn interface_bridges(project: &Project) -> Vec<BusBridge> {
    let mut bridges = Vec::new();
    for sheet in project.sheets() {
        let Some(parent) = project.for_sheet(sheet.target) else {
            continue;
        };
        let index = std::cell::OnceCell::new();
        for block in parent.sheet_symbols() {
            for pin in parent.sheet_pins(block).filter(|pin| pin.label.bus) {
                let Ok(child_bus) = parse(&pin.label.name) else {
                    continue;
                };
                let paired = index.get_or_init(|| ParentBuses::new(&parent)).paired(pin.at, &child_bus);
                for (child_name, candidates) in parent_members(&paired, &child_bus) {
                    if let Some(parent_name) = unique_parent(&candidates) {
                        bridges.push(BusBridge {
                            parent_sheet: sheet.target.id(),
                            child_sheet: block.child,
                            parent_name: parent_name.to_owned(),
                            child_name,
                        });
                    }
                }
            }
        }
    }
    bridges
}

/// Cheap whole-project summaries never expand bus member lists.
pub(crate) fn port_summary(port: &hierarchy::Label) -> Value {
    let mut row = json!({"id":format!("label-{}",port.id),"name":port.name,"direction":port.direction,"at":port.at});
    if port.bus {
        row["bus"] = json!(true);
    } else {
        row["endpoint"] = WireEndpoint::Label(port.id).inspect();
    }
    row
}

pub(crate) fn pin_summary(pin: &hierarchy::SheetPin<'_>) -> Value {
    let mut row = json!({"name":pin.label.name,"direction":pin.label.direction,"at":pin.at});
    if pin.label.bus {
        row["bus"] = json!(true);
        row["id"] = json!(format!("label-{}", pin.label.id));
    } else {
        row["endpoint"] = WireEndpoint::SheetPin(pin.label.id).inspect();
    }
    row
}

impl Session {
    pub(crate) fn inspect_bus_members(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_sheet(params["sheet"].as_str())?;
        let sheet = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown schematic sheet".into()))?;
        let id = params["id"]
            .as_str()
            .and_then(|object| schematic::wiring::parse_id(object, "net-label-"))
            .ok_or_else(|| CommandError::InvalidParams("invalid net label id".into()))?;
        let label =
            sheet.net_labels().iter().find(|entry| entry.id == id).ok_or_else(|| CommandError::NotFound("unknown net label on this sheet".into()))?;
        if label.style != Style::Bus {
            return Err(CommandError::InvalidParams("the requested net label is not a bus".into()));
        }
        let mut row = sheet.inspect_net_label(label);
        row["revision"] = json!(self.revision());
        row["sheet"] = json!(target.id());
        Ok(row)
    }

    pub(crate) fn inspect_bus_entry(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_sheet(params["sheet"].as_str())?;
        let sheet = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown schematic sheet".into()))?;
        let id = params["id"]
            .as_str()
            .and_then(|object| schematic::wiring::parse_id(object, "label-"))
            .ok_or_else(|| CommandError::InvalidParams("invalid bus entry id".into()))?;
        let mut row = if let Some(port) = sheet.hierarchical_labels().iter().find(|port| port.id == id) {
            if !port.bus {
                return Err(CommandError::InvalidParams("the requested port is not a bus".into()));
            }
            sheet.inspect_bus_port(port)
        } else {
            let pin = sheet
                .sheet_symbols()
                .iter()
                .flat_map(|block| sheet.sheet_pins(block))
                .find(|pin| pin.label.id == id)
                .ok_or_else(|| CommandError::NotFound("unknown bus entry on this sheet".into()))?;
            if !pin.label.bus {
                return Err(CommandError::InvalidParams("the requested sheet pin is not a bus".into()));
            }
            sheet.inspect_sheet_pin(&pin)
        };
        row["revision"] = json!(self.revision());
        row["sheet"] = json!(target.id());
        Ok(row)
    }
}

impl Project {
    /// Inspect one bus net label: each member with the net it joins on this sheet, or null when
    /// no ordinary label, hierarchical label or power terminal of that name exists here, plus any
    /// member mismatches against paired child bus sheet entries.
    fn inspect_net_label(&self, label: &Label) -> Value {
        let graph = self.borrowed_electrical_connectivity();
        let contacts = self.member_contacts();
        let parsed = parse(&label.name).ok();
        let resolved: Vec<_> = parsed
            .as_ref()
            .map(|bus| {
                bus.members
                    .iter()
                    .map(|member| {
                        let net =
                            contacts.get(member.qualified.as_str()).and_then(|&end| graph.overview_net_index(end)).map(|index| graph.net_name(index));
                        json!({"name": member.qualified, "net": net})
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut value = json!({"id":label.object_id(),"name":label.name,"members":resolved});
        if let Some(parent_bus) = parsed.as_ref() {
            let mismatches = self.bus_mismatches_for_net_label(label, parent_bus);
            if !mismatches.is_empty() {
                value["mismatches"] = json!(mismatches);
            }
        }
        value
    }

    /// Inspect one bus hierarchical label on its child sheet: `bus: true`, its members in written
    /// order and any mismatches against a paired parent bus label.
    fn inspect_bus_port(&self, label: &hierarchy::Label) -> Value {
        let graph = self.borrowed_electrical_connectivity();
        let contacts = self.member_contacts();
        let parsed = parse(&label.name).ok();
        let resolved: Vec<_> = parsed
            .as_ref()
            .map(|bus| {
                bus.members
                    .iter()
                    .map(|member| {
                        let net =
                            contacts.get(member.local.as_str()).and_then(|&end| graph.overview_net_index(end)).map(|index| graph.net_name(index));
                        json!({"name": member.local, "qualified": member.qualified, "net": net})
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut value = json!({
            "id": format!("label-{}", label.id),
            "name": label.name,
            "direction": label.direction,
            "at": label.at,
            "bus": true,
            "members": resolved,
        });
        if let Some(child_bus) = parsed.as_ref() {
            let mismatches = self.bus_mismatches_for_child_label(label, child_bus);
            if !mismatches.is_empty() {
                value["mismatches"] = json!(mismatches);
            }
        }
        value
    }

    /// Inspect one parent bus sheet pin: one row per child member. Only a unique matching name
    /// identifies a parent anchor; ambiguous and unmatched members have no parent name or net.
    fn inspect_sheet_pin(&self, pin: &hierarchy::SheetPin<'_>) -> Value {
        let graph = self.borrowed_electrical_connectivity();
        let contacts = self.member_contacts();
        let parsed = parse(&pin.label.name).ok();
        let mut mismatches = Vec::new();
        let resolved: Vec<_> = parsed
            .as_ref()
            .map(|bus| {
                let index = ParentBuses::new(self);
                let paired = index.paired(pin.at, bus);
                let candidates = parent_members(&paired, bus);
                mismatches = mismatches_for_pin_pairs(&paired, bus, &candidates);
                bus.members
                    .iter()
                    .map(|member| {
                        let name = candidates.get(&member.local).and_then(unique_parent);
                        let net = name
                            .and_then(|name| contacts.get(name))
                            .and_then(|&end| graph.overview_net_index(end))
                            .map(|index| graph.net_name(index));
                        json!({"name": name, "local": member.local, "net": net})
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut value = json!({
            "id": format!("label-{}", pin.label.id),
            "name": pin.label.name,
            "direction": pin.label.direction,
            "at": pin.at,
            "bus": true,
            "members": resolved,
        });
        if !mismatches.is_empty() {
            value["mismatches"] = json!(mismatches);
        }
        value
    }

    /// Mismatches on a parent bus net label against every child bus sheet pin paired with it.
    fn bus_mismatches_for_net_label(&self, label: &Label, parent_bus: &ParsedBus) -> Vec<Value> {
        let mut mismatches = Vec::new();
        let index = ParentBuses::new(self);
        for block in self.sheet_symbols() {
            for pin in self.sheet_pins(block).filter(|pin| pin.label.bus) {
                let Ok(child_bus) = parse(&pin.label.name) else {
                    continue;
                };
                let paired = index.paired(pin.at, &child_bus);
                if paired.iter().any(|(parent_label, _)| parent_label.id == label.id) {
                    let candidates = parent_members(&paired, &child_bus);
                    for (member, reason) in pair_mismatches(parent_bus, &child_bus, &candidates) {
                        mismatches.push(json!({
                            "sheet_symbol": format!("sheet-symbol-{}", block.id),
                            "pin": format!("label-{}", pin.label.id),
                            "member": member,
                            "reason": reason,
                        }));
                    }
                }
            }
        }
        mismatches
    }

    /// Mismatches on a parent bus sheet pin against every paired parent bus net label.
    fn bus_mismatches_for_pin(&self, pin: &hierarchy::SheetPin<'_>, child_bus: &ParsedBus) -> Vec<Value> {
        let index = ParentBuses::new(self);
        let paired = index.paired(pin.at, child_bus);
        let candidates = parent_members(&paired, child_bus);
        mismatches_for_pin_pairs(&paired, child_bus, &candidates)
    }

    /// Mismatches on a child bus hierarchical label against its parent sheet's paired bus label.
    fn bus_mismatches_for_child_label(&self, label: &hierarchy::Label, child_bus: &ParsedBus) -> Vec<Value> {
        let child_target = self.sheet_target();
        let Some(parent_target) = self.parent_sheet(child_target) else {
            return Vec::new();
        };
        let Some(parent) = self.for_sheet(parent_target) else {
            return Vec::new();
        };
        for block in parent.sheet_symbols().iter().filter(|block| block.child == child_target.id()) {
            if let Some(pin) = parent.sheet_pins(block).find(|pin| pin.label.id == label.id) {
                return parent.bus_mismatches_for_pin(&pin, child_bus);
            }
        }
        Vec::new()
    }

    /// The first same-sheet anchor that gives a member name its net. Every anchor of one name
    /// on a sheet is already joined, so any of them identifies the same net.
    pub(crate) fn member_contact(&self, name: &str) -> Option<WireEndpoint> {
        self.wire_markers().find(|(_, value, _, _)| self.resolved_net_name(value) == name).map(|(end, _, _, _)| end)
    }

    pub(crate) fn member_contacts(&self) -> BTreeMap<String, WireEndpoint> {
        self.wire_markers().map(|(end, name, _, _)| (self.resolved_net_name(name).into_owned(), end)).collect()
    }
}

/// Format all mismatches between one child bus sheet pin and its paired parent bus labels.
fn mismatches_for_pin_pairs(paired: &[(&Label, &ParsedBus)], child_bus: &ParsedBus, candidates: &BTreeMap<String, BTreeSet<String>>) -> Vec<Value> {
    let mut mismatches = Vec::new();
    for (parent_label, parent_bus) in paired {
        for (member, reason) in pair_mismatches(parent_bus, child_bus, candidates) {
            mismatches.push(json!({
                "bus_label": parent_label.object_id(),
                "member": member,
                "reason": reason,
            }));
        }
    }
    mismatches
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Index each parent declaration once and query each pin at the native sheet limit.
    #[test]
    fn indexed_parent_pairs_at_sheet_limit() {
        for count in [32_usize, MAX_LABELS] {
            let labels: Vec<_> = (0..count)
                .map(|id| Label {
                    id: u64::try_from(id + 1).unwrap(),
                    name: "A{X Y}".into(),
                    style: Style::Bus,
                    shape: None,
                    at: Point { x_nm: i64::try_from(id).unwrap(), y_nm: 0 },
                    rotation: 0,
                    text: None,
                })
                .collect();
            let child = parse("B{X}").unwrap();
            let index = ParentBuses::from_labels(&labels);
            for label in &labels {
                let hit = index.paired(label.at, &child);
                assert_eq!(hit.len(), 1);
                assert_eq!(hit[0].0.id, label.id);
            }
        }
    }
}
