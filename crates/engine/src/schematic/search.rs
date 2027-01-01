//! Unified read-only cross-sheet schematic search backed by `crate::query`.
//!
//! Covers every sheet in project order across symbol designators, values, visible and hidden
//! component fields, footprint assignments, net names (net labels, hierarchical ports, sheet
//! symbols/pins, and resolved connectivity nets in query expressions) and free text notes.
//! Reading changes no project snapshot, revision, selection or undo history.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    CommandError, Project, Session, SheetTarget,
    identity::Kind,
    query::{self, Comparison, Expression, ExpressionKind, Predicate, TextField},
    schematic::{Connectivity, Point, WireEndpoint, navigation},
};

/// Unified read-only cross-sheet schematic search command.
pub const SEARCH: &str = "schematic.search";

/// Maximum hits returned in one search reply.
pub const MAX_RESULTS: usize = 1_000;

/// Largest compact JSON live reply frame (`{"result":...}`, excluding LF) `schematic.search` may
/// emit. Matches `pcbcraft_mcp::live::MAX_REPLY_BYTES` so GUI, headless and live clients observe
/// the exact same deterministic prefix, total count and truncation flag.
pub const MAX_REPLY_BYTES: usize = 16 << 20;

/// Bytes wrapped around a search report by the live reply frame (`{"result":...}`, excluding LF).
const REPLY_ENVELOPE_BYTES: usize = b"{\"result\":}".len();

/// How the search input is interpreted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Parse as an object query when syntactically valid; otherwise run plain-text search.
    #[default]
    Auto,
    /// Always run plain-text substring search across all searchable schematic fields.
    Text,
    /// Always parse and evaluate as an object query (`crate::query::parse`), refusing syntax errors.
    Query,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Text => "text",
            Self::Query => "query",
        }
    }

    pub fn parse(value: &str) -> Result<Self, CommandError> {
        match value {
            "auto" => Ok(Self::Auto),
            "text" => Ok(Self::Text),
            "query" => Ok(Self::Query),
            _ => Err(CommandError::InvalidParams(format!("Invalid search mode `{value}`; expected `auto`, `text` or `query`."))),
        }
    }
}

/// Which evaluation mode actually ran after resolving `Mode::Auto`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParsedMode {
    Text,
    Query,
}

/// Parameters for [`Project::search_schematic`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub query: String,
    pub mode: Mode,
    pub case_sensitive: bool,
    pub limit: usize,
}

impl Default for Request {
    fn default() -> Self {
        Self { query: String::new(), mode: Mode::Auto, case_sensitive: false, limit: MAX_RESULTS }
    }
}

/// Canonical object kind reported in a search hit (also accepted by `kind = "..."` queries).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HitKind {
    Symbol,
    NetLabel,
    Port,
    SheetSymbol,
    Text,
}

impl HitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Symbol => "symbol",
            Self::NetLabel => "net_label",
            Self::Port => "port",
            Self::SheetSymbol => "sheet_symbol",
            Self::Text => "text",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Symbol => "Component",
            Self::NetLabel => "Net label",
            Self::Port => "Hierarchical label",
            Self::SheetSymbol => "Subsheet",
            Self::Text => "Text note",
        }
    }
}

/// Identity form carried by a search hit, per `docs/formats/object-identity.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdForm {
    Uuid,
    Counter,
}

/// Which text attribute on a hit matched the query, including hidden-field visibility.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchDetail {
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field_id: Option<String>,
    pub label: String,
    pub value: String,
    pub hidden: bool,
}

/// One matching schematic object on a sheet, ready to display or jump to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hit {
    pub sheet: Uuid,
    pub sheet_name: String,
    pub kind: HitKind,
    pub object_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uuid: Option<Uuid>,
    pub id_form: IdForm,
    pub target: navigation::Target,
    pub label: String,
    pub at: Point,
    pub matches: Vec<MatchDetail>,
}

impl Hit {
    /// Target sheet address within `project`.
    pub fn sheet_target(&self, project: &Project) -> SheetTarget {
        SheetTarget { project: project.id(), sheet: self.sheet }
    }
}

/// Complete read-only search response carrying the snapshot revision and bounded hits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub query: String,
    pub mode: Mode,
    pub parsed_mode: ParsedMode,
    pub total_hits: usize,
    pub truncated: bool,
    pub hits: Vec<Hit>,
}

/// Parameter schema for `schematic.search` `query`.
pub(crate) fn query_param_schema() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": query::MAX_QUERY_BYTES})
}

/// Parameter schema for `schematic.search` `mode`.
pub(crate) fn mode_param_schema() -> Value {
    json!({"type": "string", "enum": ["auto", "text", "query"]})
}

/// Parameter schema for `schematic.search` `limit`.
pub(crate) fn limit_param_schema() -> Value {
    json!({"type": "integer", "minimum": 1, "maximum": MAX_RESULTS})
}

/// Per-symbol field entry with its exact canvas visibility.
struct SymbolField<'a> {
    id: &'a str,
    name: &'a str,
    value: &'a str,
    hidden: bool,
}

/// Evaluation view of one schematic object on a sheet.
struct Candidate<'a> {
    sheet_id: Uuid,
    sheet_name: &'a str,
    kind: HitKind,
    object_id: String,
    uuid: Option<Uuid>,
    target: navigation::Target,
    label: String,
    at: Point,
    references: Vec<String>,
    reference_hidden: bool,
    value: Option<String>,
    value_hidden: bool,
    fields: Vec<SymbolField<'a>>,
    footprint_names: Vec<String>,
    part_groups: Vec<&'a str>,
    /// Authored label/port/pin names directly owned by this object (searched in plain-text mode).
    authored_net_names: Vec<(&'static str, &'static str, String)>,
    /// Borrowed named groups, only for queries that use `net`. Authored names stay separate.
    nets: Vec<ResolvedNet<'a>>,
    /// Resolved net class names for this object's nets.
    net_classes: BTreeSet<&'a str>,
    /// Sheet symbol name (if `HitKind::SheetSymbol`) or free text note body (if `HitKind::Text`).
    direct_text: Option<(&'static str, &'static str, &'a str)>,
    /// Typed numeric properties addressable via `property("...")` in their canonical units.
    numbers: BTreeMap<&'static str, i64>,
}

impl<'a> Candidate<'a> {
    fn id_form(&self) -> IdForm {
        if self.uuid.is_some() { IdForm::Uuid } else { IdForm::Counter }
    }

    fn text_match(&self, needle: &str, needle_lower: &str, case_sensitive: bool) -> Vec<MatchDetail> {
        let contains = |haystack: &str| {
            if case_sensitive { haystack.contains(needle) } else { haystack.to_lowercase().contains(needle_lower) }
        };
        let mut details = Vec::new();
        if let Some(reference) = self.references.first()
            && !reference.is_empty()
            && self.references.iter().any(|candidate| contains(candidate))
        {
            details.push(MatchDetail {
                source: "designator".into(),
                field_id: Some("reference".into()),
                label: "Reference".into(),
                value: reference.clone(),
                hidden: self.reference_hidden,
            });
        }
        if let Some(value) = &self.value
            && !value.is_empty()
            && contains(value)
        {
            details.push(MatchDetail {
                source: "value".into(),
                field_id: Some("value".into()),
                label: "Value".into(),
                value: value.clone(),
                hidden: self.value_hidden,
            });
        }
        for field in &self.fields {
            if !field.value.is_empty() && contains(field.value) {
                details.push(MatchDetail {
                    source: "field".into(),
                    field_id: Some(field.id.to_owned()),
                    label: field.name.to_owned(),
                    value: field.value.to_owned(),
                    hidden: field.hidden,
                });
            }
        }
        if let Some(footprint) = self.footprint_names.first()
            && self.footprint_names.iter().any(|name| contains(name))
        {
            details.push(MatchDetail {
                source: "footprint".into(),
                field_id: None,
                label: "Footprint".into(),
                value: footprint.clone(),
                hidden: true,
            });
        }
        for (source, label, name) in &self.authored_net_names {
            if !name.is_empty() && contains(name) {
                details.push(MatchDetail { source: (*source).into(), field_id: None, label: (*label).into(), value: name.clone(), hidden: false });
            }
        }
        if let Some((source, label, text)) = self.direct_text
            && !text.is_empty()
            && contains(text)
        {
            details.push(MatchDetail { source: source.into(), field_id: None, label: label.into(), value: text.to_owned(), hidden: false });
        }
        details
    }

    fn eval(&self, expression: &Expression, matches: &mut Vec<MatchDetail>) -> bool {
        match &expression.kind {
            ExpressionKind::Constant(value) => *value,
            ExpressionKind::Not(child) => {
                let mut discarded = Vec::new();
                !self.eval(child, &mut discarded)
            }
            ExpressionKind::And(children) => {
                let mut collected = Vec::new();
                for child in children {
                    if !self.eval(child, &mut collected) {
                        return false;
                    }
                }
                matches.extend(collected);
                true
            }
            ExpressionKind::Or(children) => {
                for child in children {
                    let mut branch = Vec::new();
                    if self.eval(child, &mut branch) {
                        matches.extend(branch);
                        return true;
                    }
                }
                false
            }
            ExpressionKind::Predicate(predicate) => self.eval_predicate(predicate, matches),
        }
    }

    fn eval_predicate(&self, predicate: &Predicate, matches: &mut Vec<MatchDetail>) -> bool {
        match predicate {
            Predicate::Text { field, comparison, value } => self.eval_text_field(*field, *comparison, value, matches),
            Predicate::Field { name, comparison, value } => self.eval_component_field(name, *comparison, value, matches),
            Predicate::Number { property, comparison, value } => self.eval_number(property, *comparison, value, matches),
        }
    }

    fn eval_text_field(&self, field: TextField, comparison: Comparison, target: &str, matches: &mut Vec<MatchDetail>) -> bool {
        let eq = comparison == Comparison::Equal;
        match field {
            TextField::Kind => {
                let is_equal = self.kind.as_str() == target;
                let matched = if eq { is_equal } else { !is_equal };
                if matched && eq {
                    push_unique(
                        matches,
                        MatchDetail { source: "kind".into(), field_id: None, label: "Kind".into(), value: self.kind.as_str().into(), hidden: false },
                    );
                }
                matched
            }
            TextField::Layer => !eq && !target.is_empty() || eq && target.is_empty(),
            TextField::Sheet => {
                let sheet_uuid = self.sheet_id.to_string();
                let is_equal = self.sheet_name == target || sheet_uuid == target;
                let matched = if eq { is_equal } else { !is_equal };
                if matched && eq {
                    push_unique(
                        matches,
                        MatchDetail { source: "sheet".into(), field_id: None, label: "Sheet".into(), value: self.sheet_name.into(), hidden: false },
                    );
                }
                matched
            }
            TextField::PartReference => {
                let is_equal =
                    if self.references.is_empty() { target.is_empty() } else { self.references.iter().any(|reference| reference == target) };
                let matched = if eq { is_equal } else { !is_equal };
                if matched
                    && eq
                    && let Some(reference) = self.references.first()
                {
                    push_unique(
                        matches,
                        MatchDetail {
                            source: "designator".into(),
                            field_id: Some("reference".into()),
                            label: "Reference".into(),
                            value: reference.clone(),
                            hidden: self.reference_hidden,
                        },
                    );
                }
                matched
            }
            TextField::Value => {
                let actual = self.value.as_deref().unwrap_or("");
                let is_equal = actual == target;
                let matched = if eq { is_equal } else { !is_equal };
                if matched && eq && !actual.is_empty() {
                    push_unique(
                        matches,
                        MatchDetail {
                            source: "value".into(),
                            field_id: Some("value".into()),
                            label: "Value".into(),
                            value: actual.into(),
                            hidden: self.value_hidden,
                        },
                    );
                }
                matched
            }
            TextField::Footprint => {
                let is_equal =
                    if self.footprint_names.is_empty() { target.is_empty() } else { self.footprint_names.iter().any(|name| name == target) };
                let matched = if eq { is_equal } else { !is_equal };
                if matched
                    && eq
                    && let Some(footprint) = self.footprint_names.first()
                {
                    push_unique(
                        matches,
                        MatchDetail { source: "footprint".into(), field_id: None, label: "Footprint".into(), value: footprint.clone(), hidden: true },
                    );
                }
                matched
            }
            TextField::PartGroup => {
                let is_equal = if self.part_groups.is_empty() { target.is_empty() } else { self.part_groups.contains(&target) };
                let matched = if eq { is_equal } else { !is_equal };
                if matched && eq && !target.is_empty() {
                    push_unique(
                        matches,
                        MatchDetail { source: "part_group".into(), field_id: None, label: "Part group".into(), value: target.into(), hidden: false },
                    );
                }
                matched
            }
            TextField::Net => {
                let is_equal = if target.is_empty() {
                    self.authored_net_names.is_empty() && self.nets.is_empty()
                } else {
                    self.authored_net_names.iter().any(|(_, _, name)| name == target) || self.nets.iter().any(|net| net.contains(target))
                };
                let matched = if eq { is_equal } else { !is_equal };
                if matched && eq && !target.is_empty() {
                    push_unique(
                        matches,
                        MatchDetail { source: "net".into(), field_id: None, label: "Net".into(), value: target.into(), hidden: false },
                    );
                }
                matched
            }
            TextField::NetClass => {
                let is_equal = if self.net_classes.is_empty() { target.is_empty() } else { self.net_classes.contains(target) };
                let matched = if eq { is_equal } else { !is_equal };
                if matched && eq && !target.is_empty() {
                    push_unique(
                        matches,
                        MatchDetail { source: "net_class".into(), field_id: None, label: "Net class".into(), value: target.into(), hidden: false },
                    );
                }
                matched
            }
            TextField::Text => {
                let mut found = None::<MatchDetail>;
                if let Some((source, label, text)) = self.direct_text
                    && text == target
                {
                    found = Some(MatchDetail { source: source.into(), field_id: None, label: label.into(), value: text.into(), hidden: false });
                } else if let Some((source, label, name)) = self.authored_net_names.iter().find(|(_, _, name)| name == target) {
                    found =
                        Some(MatchDetail { source: (*source).into(), field_id: None, label: (*label).into(), value: name.clone(), hidden: false });
                } else if self.references.iter().any(|r| r == target) {
                    found = Some(MatchDetail {
                        source: "designator".into(),
                        field_id: Some("reference".into()),
                        label: "Reference".into(),
                        value: target.into(),
                        hidden: self.reference_hidden,
                    });
                } else if self.value.as_deref() == Some(target) {
                    found = Some(MatchDetail {
                        source: "value".into(),
                        field_id: Some("value".into()),
                        label: "Value".into(),
                        value: target.into(),
                        hidden: self.value_hidden,
                    });
                } else if let Some(field) = self.fields.iter().find(|field| field.value == target) {
                    found = Some(MatchDetail {
                        source: "field".into(),
                        field_id: Some(field.id.into()),
                        label: field.name.into(),
                        value: field.value.into(),
                        hidden: field.hidden,
                    });
                }
                let is_equal = found.is_some();
                let matched = if eq { is_equal } else { !is_equal };
                if matched && let Some(detail) = found {
                    push_unique(matches, detail);
                }
                matched
            }
        }
    }

    fn eval_component_field(&self, name: &str, comparison: Comparison, target: &str, matches: &mut Vec<MatchDetail>) -> bool {
        let eq = comparison == Comparison::Equal;
        // Resolve stable field IDs before display names so a renamed display caption on another
        // field can never shadow a field's stable identifier.
        let field = self
            .fields
            .iter()
            .find(|field| field.id.eq_ignore_ascii_case(name))
            .or_else(|| self.fields.iter().find(|field| field.name.eq_ignore_ascii_case(name)));
        let actual = field.map_or("", |f| f.value);
        let is_equal = actual == target;
        let matched = if eq { is_equal } else { !is_equal };
        if matched
            && eq
            && let Some(field) = field
        {
            push_unique(
                matches,
                MatchDetail {
                    source: "field".into(),
                    field_id: Some(field.id.into()),
                    label: field.name.into(),
                    value: field.value.into(),
                    hidden: field.hidden,
                },
            );
        }
        matched
    }

    fn eval_number(&self, property: &str, comparison: Comparison, target: &str, matches: &mut Vec<MatchDetail>) -> bool {
        // Resolve only known typed numeric properties with canonical units; arbitrary component
        // metadata stays on `field(...)` and is never inferred as a numeric property.
        let Some(&actual) = self.numbers.get(property) else { return false };
        let actual_str = actual.to_string();
        let Some(ord) = compare_decimals(&actual_str, target) else { return false };
        let matched = match comparison {
            Comparison::Equal => ord == Ordering::Equal,
            Comparison::NotEqual => ord != Ordering::Equal,
            Comparison::Less => ord == Ordering::Less,
            Comparison::LessOrEqual => ord != Ordering::Greater,
            Comparison::Greater => ord == Ordering::Greater,
            Comparison::GreaterOrEqual => ord != Ordering::Less,
        };
        if matched {
            push_unique(matches, MatchDetail { source: "property".into(), field_id: None, label: property.into(), value: actual_str, hidden: false });
        }
        matched
    }

    fn into_hit(self, matches: Vec<MatchDetail>) -> Hit {
        let id_form = self.id_form();
        Hit {
            sheet: self.sheet_id,
            sheet_name: self.sheet_name.to_owned(),
            kind: self.kind,
            object_id: self.object_id,
            uuid: self.uuid,
            id_form,
            target: self.target,
            label: self.label,
            at: self.at,
            matches,
        }
    }
}

fn push_unique(list: &mut Vec<MatchDetail>, detail: MatchDetail) {
    if !list.contains(&detail) {
        list.push(detail);
    }
}

/// Only request electrical projections for selectors present anywhere in the parsed query.
fn uses_field(expression: &Expression, wanted: TextField) -> bool {
    match &expression.kind {
        ExpressionKind::Predicate(Predicate::Text { field, .. }) => *field == wanted,
        ExpressionKind::Not(child) => uses_field(child, wanted),
        ExpressionKind::And(children) | ExpressionKind::Or(children) => children.iter().any(|child| uses_field(child, wanted)),
        ExpressionKind::Constant(_) | ExpressionKind::Predicate(_) => false,
    }
}

/// One endpoint borrows its group's names rather than copying all aliases into every candidate.
struct ResolvedNet<'a> {
    primary: Option<&'a str>,
    aliases: &'a [String],
}

impl<'a> ResolvedNet<'a> {
    /// Ignore unnamed stubs, including the display-only `Unconnected` fallback. `assign_names`
    /// sorts aliases, so the last entry suffices to check for any nonempty name.
    fn at(graph: Option<&'a Connectivity>, endpoint: WireEndpoint) -> Option<Self> {
        let graph = graph?;
        let index = graph.overview_net_index(endpoint)?;
        let primary = graph.borrowed_net_name(index).filter(|name| !name.is_empty());
        let aliases = graph.net_names(index);
        (primary.is_some() || aliases.last().is_some_and(|name| !name.is_empty())).then_some(Self { primary, aliases })
    }

    /// Match a nonempty exact name, including generated names and aliases on other sheets.
    fn contains(&self, target: &str) -> bool {
        self.primary == Some(target)
            || self
                .aliases
                .binary_search_by(|name| {
                    #[cfg(test)]
                    ALIAS_COMPARISONS.with(|count| count.set(count.get() + 1));
                    name.as_str().cmp(target)
                })
                .is_ok()
    }
}

/// Insert every active net class name bound to `net_id` into `out`.
fn insert_net_classes<'a>(net_id: Option<&Uuid>, net_class_names_by_net: &BTreeMap<Uuid, Vec<&'a str>>, out: &mut BTreeSet<&'a str>) {
    if let Some(names) = net_id.and_then(|id| net_class_names_by_net.get(id)) {
        out.extend(names.iter().copied());
    }
}

/// Count compact JSON bytes, including string escaping, without allocating an encoded buffer.
fn json_bytes(value: &impl Serialize) -> usize {
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    if serde_json::to_writer(&mut counter, value).is_err() { usize::MAX } else { counter.0 }
}

/// Split a canonical decimal string (`[+-]?digits(.digits)?`) into `(negative, int, frac)`.
fn parse_canonical_decimal(s: &str) -> Option<(bool, &str, &str)> {
    let (neg, rest) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    let (int_raw, frac_raw) = rest.split_once('.').unwrap_or((rest, ""));
    if int_raw.is_empty() || !int_raw.bytes().all(|b| b.is_ascii_digit()) || !frac_raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let int_part = int_raw.trim_start_matches('0');
    let frac_part = frac_raw.trim_end_matches('0');
    let is_zero = int_part.is_empty() && frac_part.is_empty();
    Some((neg && !is_zero, int_part, frac_part))
}

/// Exact comparison of canonical decimal strings (`[+-]?digits(.digits)?`) without floats.
pub(crate) fn compare_decimals(lhs: &str, rhs: &str) -> Option<Ordering> {
    let (l_neg, l_int, l_frac) = parse_canonical_decimal(lhs)?;
    let (r_neg, r_int, r_frac) = parse_canonical_decimal(rhs)?;
    if l_neg != r_neg {
        return Some(if l_neg { Ordering::Less } else { Ordering::Greater });
    }
    let mag = l_int.len().cmp(&r_int.len()).then_with(|| l_int.cmp(r_int)).then_with(|| l_frac.cmp(r_frac));
    Some(if l_neg { mag.reverse() } else { mag })
}

#[cfg(test)]
std::thread_local! {
    static SEARCH_EVALUATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static GRAPH_REQUESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CLASS_REQUESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ALIAS_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Project {
    /// Search every sheet in project order without mutating state, revision or history.
    pub fn search_schematic(&self, revision: u64, request: &Request) -> Result<Report, CommandError> {
        self.search_schematic_within(revision, request, MAX_REPLY_BYTES)
    }

    /// Search every sheet in project order, keeping the serialized `{"result":...}` frame within
    /// `max_reply_bytes` by retaining a deterministic prefix of hits while counting all matches.
    pub(crate) fn search_schematic_within(&self, revision: u64, request: &Request, max_reply_bytes: usize) -> Result<Report, CommandError> {
        #[cfg(test)]
        SEARCH_EVALUATIONS.with(|count| count.set(count.get() + 1));
        if request.query.len() > query::MAX_QUERY_BYTES {
            return Err(CommandError::InvalidParams(format!("Search query exceeds {} UTF-8 bytes.", query::MAX_QUERY_BYTES)));
        }
        let trimmed = request.query.trim();
        if trimmed.is_empty() {
            return Err(CommandError::InvalidParams("Search query must not be empty.".into()));
        }
        let limit = request.limit.clamp(1, MAX_RESULTS);
        // Parse the original query without trimming so syntax diagnostics report original UTF-8
        // byte offsets (docs/design/object-queries.md); plain-text fallback still uses `trimmed`.
        let parsed = match request.mode {
            Mode::Text => None,
            Mode::Query => Some(query::parse(&request.query).map_err(|err| CommandError::InvalidParams(format!("Invalid query ({err})")))?),
            Mode::Auto => query::parse(&request.query).ok(),
        };
        let parsed_mode = if parsed.is_some() { ParsedMode::Query } else { ParsedMode::Text };
        let needle_lower = trimmed.to_lowercase();

        // Measure the worst-case report envelope (`usize::MAX` has maximum digits and `"false"` is
        // 1 byte longer than `"true"`), including exact JSON escaping of `query` and the live
        // `{"result":...}` wrapper, so incremental hit accounting never underestimates the frame.
        let reply_budget = max_reply_bytes.saturating_sub(REPLY_ENVELOPE_BYTES);
        let base_bytes = json_bytes(&Report {
            project: self.id(),
            revision,
            query: trimmed.to_owned(),
            mode: request.mode,
            parsed_mode,
            total_hits: usize::MAX,
            truncated: false,
            hits: Vec::new(),
        });

        // Share part.inspect_fields' physical-component projection; each placed unit below
        // still contributes its own destination, displayed value and field visibility.
        let rows = self.component_rows();
        let components: BTreeMap<_, _> = rows.iter().map(|row| (row.component.as_str(), row)).collect();
        let part_group_names: BTreeMap<Uuid, &str> = self.part_groups().groups.iter().map(|group| (group.id, group.name.as_str())).collect();
        let needs = |field| parsed.as_ref().is_some_and(|query| uses_field(&query.expression, field));
        let connectivity = needs(TextField::Net).then(|| {
            #[cfg(test)]
            GRAPH_REQUESTS.with(|count| count.set(count.get() + 1));
            self.borrowed_electrical_connectivity()
        });
        let class_names: BTreeMap<Uuid, &str> = if needs(TextField::NetClass) {
            #[cfg(test)]
            CLASS_REQUESTS.with(|count| count.set(count.get() + 1));
            self.net_classes().definitions.iter().map(|def| (def.id, def.name.as_str())).collect()
        } else {
            BTreeMap::new()
        };
        let classified = if class_names.is_empty() { Default::default() } else { self.classified_anchors().unwrap_or_default() };
        let net_class_names_by_net: BTreeMap<Uuid, Vec<&str>> = if classified.is_empty() {
            BTreeMap::new()
        } else {
            self.net_registry
                .records
                .iter()
                .filter(|record| matches!(record.state, crate::nets::State::Active {}) && !record.class_bindings.is_empty())
                .map(|record| {
                    let names = record.class_bindings.iter().filter_map(|binding| class_names.get(&binding.class).copied()).collect();
                    (record.id, names)
                })
                .collect()
        };

        let mut total_hits = 0usize;
        let mut hits = Vec::new();
        let mut used_bytes = base_bytes;
        let mut byte_budget_hit = base_bytes > reply_budget;
        let mut accept = |candidate: Candidate<'_>| {
            let matched_details = if let Some(ast) = &parsed {
                let mut details = Vec::new();
                if !candidate.eval(&ast.expression, &mut details) {
                    return;
                }
                if details.is_empty() {
                    // The report already carries `query` once at the top level; avoid duplicating
                    // the raw query string across every matching hit.
                    details.push(MatchDetail {
                        source: "query".into(),
                        field_id: None,
                        label: "Query".into(),
                        value: "matched".into(),
                        hidden: false,
                    });
                }
                details
            } else {
                let details = candidate.text_match(trimmed, &needle_lower, request.case_sensitive);
                if details.is_empty() {
                    return;
                }
                details
            };
            total_hits += 1;
            if hits.len() < limit && !byte_budget_hit {
                let hit = candidate.into_hit(matched_details);
                let needed = json_bytes(&hit).saturating_add(usize::from(!hits.is_empty()));
                if used_bytes.saturating_add(needed) <= reply_budget {
                    used_bytes = used_bytes.saturating_add(needed);
                    hits.push(hit);
                } else {
                    byte_budget_hit = true;
                }
            }
        };

        for sheet in self.sheets.iter() {
            let sheet_target = SheetTarget { project: self.id(), sheet: sheet.sheet_id };
            let Some(projected) = self.for_sheet(sheet_target) else { continue };

            // 1. Symbols (placed component units): designator, value, visible & hidden fields,
            //    footprint, part groups, connected nets & net classes.
            for symbol in sheet.symbols.iter() {
                let component = components.get(symbol.component_id().as_str());
                let base_ref = self.reference(symbol);
                let display_ref = symbol.display_reference(&base_ref);
                let mut references = vec![display_ref.clone()];
                if base_ref != display_ref {
                    references.push(base_ref);
                }
                let reference_hidden = symbol.field_layout.get("reference").is_some_and(|layout| !layout.visible);
                let display_val = projected.display_value(symbol);
                let value_hidden = symbol.field_layout.get("value").is_some_and(|layout| !layout.visible);

                let fields: Vec<SymbolField<'_>> = component
                    .map(|part| {
                        part.fields
                            .iter()
                            .map(|(id, field)| SymbolField {
                                id: id.as_str(),
                                name: field.name.as_str(),
                                value: field.value.as_str(),
                                hidden: !symbol.field_layout.get(id.as_str()).is_some_and(|layout| layout.visible),
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                let mut footprint_names = Vec::new();
                if let Some(assignment) = component.and_then(|row| row.footprint.as_ref()) {
                    footprint_names.push(assignment.name.clone());
                    if !footprint_names.iter().any(|n| n == &assignment.definition) {
                        footprint_names.push(assignment.definition.clone());
                    }
                    let qualified = format!("{}/{}", assignment.library, assignment.definition);
                    if !footprint_names.iter().any(|n| n == &qualified) {
                        footprint_names.push(qualified);
                    }
                }

                let part_groups: Vec<&str> =
                    self.groups_of_part_instance(symbol.component).filter_map(|group_id| part_group_names.get(&group_id).copied()).collect();

                let mut nets = Vec::new();
                if connectivity.is_some() {
                    nets.extend(symbol.terminals().into_iter().filter_map(|pin| ResolvedNet::at(connectivity, WireEndpoint::Terminal(pin))));
                }
                let mut net_classes = BTreeSet::new();
                if !classified.terminals.is_empty() {
                    for pin in symbol.unit_definition().pins() {
                        let net = classified.terminals.get(&(symbol.component, pin.number.clone()));
                        insert_net_classes(net, &net_class_names_by_net, &mut net_classes);
                    }
                }

                let label = if display_val.is_empty() { display_ref.clone() } else { format!("{display_ref} · {display_val}") };
                let mut numbers = BTreeMap::new();
                numbers.insert("x_nm", symbol.position.x_nm);
                numbers.insert("y_nm", symbol.position.y_nm);
                numbers.insert("rotation", i64::from(symbol.turns()) * 90);
                numbers.insert("pins", symbol.unit_definition().pins().len() as i64);

                accept(Candidate {
                    sheet_id: sheet.sheet_id,
                    sheet_name: &sheet.sheet_name,
                    kind: HitKind::Symbol,
                    object_id: symbol.id(),
                    uuid: self.object_uuid(Kind::Symbol, symbol.ordinal),
                    target: navigation::Target::Symbol(symbol.id()),
                    label,
                    at: symbol.position,
                    references,
                    reference_hidden,
                    value: Some(display_val.into_owned()),
                    value_hidden,
                    fields,
                    footprint_names,
                    part_groups,
                    authored_net_names: Vec::new(),
                    nets,
                    net_classes,
                    direct_text: None,
                    numbers,
                });
            }

            // 2. Net labels (local, global, bus).
            for label in sheet.net_labels.iter() {
                let nets = ResolvedNet::at(connectivity, WireEndpoint::NetLabel(label.id)).into_iter().collect();
                let mut net_classes = BTreeSet::new();
                insert_net_classes(classified.labels.get(&label.id), &net_class_names_by_net, &mut net_classes);
                let mut numbers = BTreeMap::new();
                numbers.insert("x_nm", label.at.x_nm);
                numbers.insert("y_nm", label.at.y_nm);
                numbers.insert("rotation", i64::from(label.rotation));
                accept(Candidate {
                    sheet_id: sheet.sheet_id,
                    sheet_name: &sheet.sheet_name,
                    kind: HitKind::NetLabel,
                    object_id: label.object_id(),
                    uuid: self.object_uuid(Kind::NetLabel, label.id),
                    target: navigation::Target::NetLabel(label.object_id()),
                    label: label.name.clone(),
                    at: label.at,
                    references: Vec::new(),
                    reference_hidden: false,
                    value: None,
                    value_hidden: false,
                    fields: Vec::new(),
                    footprint_names: Vec::new(),
                    part_groups: Vec::new(),
                    authored_net_names: vec![("net_label", "Net label", label.name.clone())],
                    nets,
                    net_classes,
                    direct_text: None,
                    numbers,
                });
            }

            // 3. Hierarchical ports (labels).
            for port in sheet.labels.iter() {
                let nets = ResolvedNet::at(connectivity, WireEndpoint::Label(port.id)).into_iter().collect();
                let mut net_classes = BTreeSet::new();
                insert_net_classes(classified.ports.get(&port.id), &net_class_names_by_net, &mut net_classes);
                let mut numbers = BTreeMap::new();
                numbers.insert("x_nm", port.at.x_nm);
                numbers.insert("y_nm", port.at.y_nm);
                accept(Candidate {
                    sheet_id: sheet.sheet_id,
                    sheet_name: &sheet.sheet_name,
                    kind: HitKind::Port,
                    object_id: format!("label-{}", port.id),
                    uuid: self.object_uuid(Kind::Port, port.id),
                    target: navigation::Target::Port(port.id),
                    label: port.name.clone(),
                    at: port.at,
                    references: Vec::new(),
                    reference_hidden: false,
                    value: None,
                    value_hidden: false,
                    fields: Vec::new(),
                    footprint_names: Vec::new(),
                    part_groups: Vec::new(),
                    authored_net_names: vec![("port", "Hierarchical label", port.name.clone())],
                    nets,
                    net_classes,
                    direct_text: None,
                    numbers,
                });
            }

            // 4. Hierarchical sheet symbols (subsheets & their pins).
            for block in sheet.subsheets.iter() {
                let child_name = projected.child_name(block);
                let mut authored_net_names = Vec::new();
                let mut nets = Vec::new();
                let mut net_classes = BTreeSet::new();
                for pin in projected.sheet_pins(block) {
                    authored_net_names.push(("sheet_pin", "Sheet pin", pin.label.name.clone()));
                    nets.extend(ResolvedNet::at(connectivity, WireEndpoint::SheetPin(pin.label.id)));
                    insert_net_classes(classified.ports.get(&pin.label.id), &net_class_names_by_net, &mut net_classes);
                }
                let mut numbers = BTreeMap::new();
                numbers.insert("x_nm", block.at.x_nm);
                numbers.insert("y_nm", block.at.y_nm);
                accept(Candidate {
                    sheet_id: sheet.sheet_id,
                    sheet_name: &sheet.sheet_name,
                    kind: HitKind::SheetSymbol,
                    object_id: format!("sheet-symbol-{}", block.id),
                    uuid: self.object_uuid(Kind::SheetSymbol, block.id),
                    target: navigation::Target::SheetSymbol(block.id),
                    label: child_name.to_owned(),
                    at: block.at,
                    references: Vec::new(),
                    reference_hidden: false,
                    value: None,
                    value_hidden: false,
                    fields: Vec::new(),
                    footprint_names: Vec::new(),
                    part_groups: Vec::new(),
                    authored_net_names,
                    nets,
                    net_classes,
                    direct_text: Some(("sheet_symbol", "Subsheet", child_name)),
                    numbers,
                });
            }

            // 5. Free text notes.
            for note in sheet.texts.iter() {
                let mut numbers = BTreeMap::new();
                numbers.insert("x_nm", note.at.x_nm);
                numbers.insert("y_nm", note.at.y_nm);
                numbers.insert("rotation", i64::from(note.rotation));
                numbers.insert("height_nm", note.height_nm);
                accept(Candidate {
                    sheet_id: sheet.sheet_id,
                    sheet_name: &sheet.sheet_name,
                    kind: HitKind::Text,
                    object_id: note.object_id(),
                    uuid: None,
                    target: navigation::Target::Text(note.object_id()),
                    label: note.text.clone(),
                    at: note.at,
                    references: Vec::new(),
                    reference_hidden: false,
                    value: None,
                    value_hidden: false,
                    fields: Vec::new(),
                    footprint_names: Vec::new(),
                    part_groups: Vec::new(),
                    authored_net_names: Vec::new(),
                    nets: Vec::new(),
                    net_classes: BTreeSet::new(),
                    direct_text: Some(("note", "Text note", &note.text)),
                    numbers,
                });
            }
        }

        Ok(Report {
            project: self.id(),
            revision,
            query: trimmed.to_owned(),
            mode: request.mode,
            parsed_mode,
            total_hits,
            truncated: total_hits > hits.len(),
            hits,
        })
    }
}

impl Session {
    /// Execute `schematic.search` against the open project without changing revision or history.
    pub(crate) fn search_schematic(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let query = params["query"].as_str().ok_or_else(|| CommandError::InvalidParams("`query` must be a string.".into()))?;
        let mode = match params.get("mode").and_then(Value::as_str) {
            Some(mode) => Mode::parse(mode)?,
            None => Mode::Auto,
        };
        let case_sensitive = params.get("case_sensitive").and_then(Value::as_bool).unwrap_or(false);
        let limit = match params.get("limit").and_then(Value::as_u64) {
            Some(n) => (n as usize).clamp(1, MAX_RESULTS),
            None => MAX_RESULTS,
        };
        let report = project.search_schematic(self.revision, &Request { query: query.to_owned(), mode, case_sensitive, limit })?;
        serde_json::to_value(&report).map_err(|err| CommandError::InvalidParams(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PLACE_RESISTOR, SET_SYMBOL_FIELDS, hierarchy, net_labels, persistence::encode_documents, sheet_text, sheets};

    fn multi_sheet_fixture() -> Session {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name": "Search fixture"})).unwrap();
        for name in ["Power", "Signals"] {
            let rev = session.revision();
            session.apply(sheets::CREATE_SHEET, &json!({"name": name, "expected_revision": rev})).unwrap();
        }
        let sheet_ids: Vec<_> = session.project().unwrap().sheets().map(|s| s.target).collect();
        assert_eq!(sheet_ids.len(), 3);
        for (row, &sheet) in sheet_ids.iter().enumerate() {
            for col in 0..4 {
                let x_nm = col * 12_700_000;
                let y_nm = row as i64 * 5_080_000;
                let rev = session.revision();
                session.apply(PLACE_RESISTOR, &json!({"sheet": sheet.id(), "x_nm": x_nm, "y_nm": y_nm, "expected_revision": rev})).unwrap();
                let proj = session.project().unwrap().for_sheet(sheet).unwrap();
                let symbol = proj.symbols().last().unwrap();
                let reference = proj.reference(symbol);
                let uuid = proj.object_uuid(Kind::Symbol, symbol.ordinal).unwrap().to_string();
                let rev = session.revision();
                session
                    .apply(
                        SET_SYMBOL_FIELDS,
                        &json!({
                            "sheet": sheet.id(),
                            "symbol": uuid,
                            "reference": reference,
                            "value": "10k",
                            "expected_revision": rev,
                        }),
                    )
                    .unwrap();
            }
        }
        session
    }

    /// Done test (engine side): searching `'10k'` across 3 sheets returns all 12 hits across all 3
    /// sheets in deterministic sheet order, without changing snapshot, revision or undo history.
    #[test]
    fn search_10k_returns_all_twelve_hits_across_three_sheets_read_only() {
        let mut session = multi_sheet_fixture();
        let before = session.snapshot().unwrap();
        let before_bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = session.inspect();

        let reply = session.execute(SEARCH, &json!({"query": "10k"})).unwrap();
        assert_eq!(reply["revision"], revision);
        assert_eq!(reply["parsed_mode"], "text");
        assert_eq!(reply["total_hits"], 12);
        assert_eq!(reply["truncated"], false);
        let hits = reply["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 12);

        let sheets: BTreeSet<&str> = hits.iter().map(|hit| hit["sheet_name"].as_str().unwrap()).collect();
        assert_eq!(sheets.len(), 3);
        assert!(sheets.contains("Power"));
        assert!(sheets.contains("Signals"));
        for hit in hits {
            assert_eq!(hit["kind"], "symbol");
            assert_eq!(hit["id_form"], "uuid");
            assert!(hit["uuid"].as_str().is_some());
            assert!(hit["matches"].as_array().unwrap().iter().any(|m| m["source"] == "value" && m["value"] == "10k"));
        }

        // Structured query finds the exact same 12 hits via `agents-reliability-02`.
        let structured = session.execute(SEARCH, &json!({"query": r#"value = "10k""#})).unwrap();
        assert_eq!(structured["parsed_mode"], "query");
        assert_eq!(structured["total_hits"], 12);

        // Structured query filtered to one sheet returns exactly 4 hits on Power.
        let power_only = session.execute(SEARCH, &json!({"query": r#"value = "10k" and sheet = "Power""#, "mode": "query"})).unwrap();
        assert_eq!(power_only["total_hits"], 4);
        assert!(power_only["hits"].as_array().unwrap().iter().all(|h| h["sheet_name"] == "Power"));

        // Completely read-only.
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        assert_eq!(session.inspect(), history);
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
    }

    /// Unified search covers designators, values, hidden component fields, net labels,
    /// hierarchical ports and free text notes across sheets in a single query.
    #[test]
    fn search_covers_designators_values_hidden_fields_nets_and_notes() {
        let mut session = multi_sheet_fixture();
        let sheet_ids: Vec<_> = session.project().unwrap().sheets().map(|s| s.target).collect();
        let (main_sheet, power, signals) = (sheet_ids[0], sheet_ids[1], sheet_ids[2]);

        // Add hidden optional fields (standard optional fields default to visible = false) on R1.
        let r1_comp = session.project().unwrap().for_sheet(main_sheet).unwrap().symbols()[0].component_id();
        let rev = session.revision();
        session
            .apply(
                crate::part_instances::SET_FIELDS,
                &json!({
                    "expected_revision": rev,
                    "edits": [{
                        "component": r1_comp,
                        "fields": {
                            "manufacturer": {"name": "Manufacturer", "value": "Yageo-Alpha"},
                            "manufacturer_part_number": {"name": "MPN", "value": "RC0603-ALPHA-10K"}
                        }
                    }]
                }),
            )
            .unwrap();

        // Add net label on Power, hierarchical port on Signals, free text note on Power.
        let rev = session.revision();
        session
            .apply(
                net_labels::ADD,
                &json!({"sheet": power.id(), "name": "ALPHA_NET", "style": "local", "x_nm": 2_540_000, "y_nm": -5_080_000, "expected_revision": rev}),
            )
            .unwrap();
        let rev = session.revision();
        session
            .apply(
                hierarchy::ADD_LABEL,
                &json!({"sheet": signals.id(), "name": "ALPHA_PORT", "direction": "input", "x_nm": -2_540_000, "y_nm": 7_620_000, "expected_revision": rev}),
            )
            .unwrap();
        let rev = session.revision();
        session
            .apply(
                sheet_text::ADD,
                &json!({"sheet": power.id(), "text": "Verify ALPHA pullup", "x_nm": 0, "y_nm": -7_620_000, "expected_revision": rev}),
            )
            .unwrap();

        // Single case-insensitive plain-text query finds hidden field, net label, port, and note!
        let reply = session.execute(SEARCH, &json!({"query": "alpha"})).unwrap();
        assert_eq!(reply["parsed_mode"], "text");
        assert_eq!(reply["total_hits"], 4);
        let hits = reply["hits"].as_array().unwrap();
        let kinds: Vec<&str> = hits.iter().map(|h| h["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, vec!["symbol", "net_label", "text", "port"]);

        // Hidden field hit reports `hidden: true` and both matching fields.
        let symbol_matches = hits[0]["matches"].as_array().unwrap();
        assert!(symbol_matches.iter().any(|m| m["field_id"] == "manufacturer" && m["hidden"] == true));
        assert!(symbol_matches.iter().any(|m| m["field_id"] == "manufacturer_part_number" && m["hidden"] == true));

        // Free text note reports counter identity form and resolves via navigation::locate_object.
        assert_eq!(hits[2]["id_form"], "counter");
        assert!(hits[2].get("uuid").is_none());
        let note_target: navigation::Target = serde_json::from_value(hits[2]["target"].clone()).unwrap();
        assert!(navigation::locate_object(session.project().unwrap(), power, &note_target).is_some());

        // Structured query over hidden field, note kind, and numeric coordinate!
        let by_field = session.execute(SEARCH, &json!({"query": r#"field("manufacturer") = "Yageo-Alpha""#, "mode": "query"})).unwrap();
        assert_eq!(by_field["total_hits"], 1);
        assert_eq!(by_field["hits"][0]["kind"], "symbol");

        let by_note_kind = session.execute(SEARCH, &json!({"query": r#"kind = "text" and sheet = "Power""#, "mode": "query"})).unwrap();
        assert_eq!(by_note_kind["total_hits"], 1);
        assert_eq!(by_note_kind["hits"][0]["label"], "Verify ALPHA pullup");

        let by_coord = session.execute(SEARCH, &json!({"query": r#"kind = "symbol" and property("x_nm") >= 25400000"#, "mode": "query"})).unwrap();
        assert_eq!(by_coord["total_hits"], 6);

        // Strict query mode returns ParseError diagnostic with byte offset on malformed syntax.
        let err = session.execute(SEARCH, &json!({"query": r#"kind = "symbol" and ("#, "mode": "query"})).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams);
        assert!(err.to_string().contains("byte 21"), "{err}");

        // Text mode forces literal search even for valid query keywords like `true`.
        let rev = session.revision();
        session
            .apply(
                sheet_text::ADD,
                &json!({"sheet": main_sheet.id(), "text": "true value note", "x_nm": 0, "y_nm": -5_080_000, "expected_revision": rev}),
            )
            .unwrap();
        let forced_text = session.execute(SEARCH, &json!({"query": "true", "mode": "text"})).unwrap();
        assert_eq!(forced_text["parsed_mode"], "text");
        assert_eq!(forced_text["total_hits"], 1);
        assert_eq!(forced_text["hits"][0]["kind"], "text");
    }

    /// Limit bounds the returned list while preserving `total_hits` and `truncated`.
    #[test]
    fn search_respects_limit_and_truncation() {
        let mut session = multi_sheet_fixture();
        let reply = session.execute(SEARCH, &json!({"query": "10k", "limit": 5})).unwrap();
        assert_eq!(reply["total_hits"], 12);
        assert_eq!(reply["truncated"], true);
        assert_eq!(reply["hits"].as_array().unwrap().len(), 5);
    }

    /// A renamed display caption on another field cannot shadow a field's stable identifier.
    #[test]
    fn field_lookup_resolves_stable_id_before_display_name() {
        let mut session = multi_sheet_fixture();
        let main_sheet = session.project().unwrap().sheets().next().unwrap().target;
        let r1 = session.project().unwrap().for_sheet(main_sheet).unwrap().symbols()[0].clone();
        let r1_id = r1.id();
        let rev = session.revision();
        session
            .apply(
                crate::part_instances::SET_FIELDS,
                &json!({
                    "expected_revision": rev,
                    "edits": [{
                        "component": r1.component_id(),
                        "fields": {
                            "description": {"name": "Manufacturer", "value": "X"},
                            "manufacturer": {"name": "Vendor", "value": "Yageo"}
                        }
                    }]
                }),
            )
            .unwrap();

        // Stable ID `manufacturer` resolves to the `manufacturer` field (renamed `Vendor`), not
        // the alphabetically earlier `description` field whose display name is `Manufacturer`.
        let by_id = session.execute(SEARCH, &json!({"query": r#"field("manufacturer") = "Yageo""#, "mode": "query"})).unwrap();
        assert_eq!(by_id["total_hits"], 1);
        assert_eq!(by_id["hits"][0]["object_id"], r1_id);
        let details = by_id["hits"][0]["matches"].as_array().unwrap();
        assert!(
            details.iter().any(|m| {
                m["source"] == "field" && m["field_id"] == "manufacturer" && m["label"] == "Vendor" && m["value"] == "Yageo" && m["hidden"] == true
            }),
            "{details:?}"
        );

        let shadowed = session.execute(SEARCH, &json!({"query": r#"field("manufacturer") = "X""#, "mode": "query"})).unwrap();
        assert_eq!(shadowed["total_hits"], 0);

        let not_x = session.execute(SEARCH, &json!({"query": r#"field("manufacturer") != "X""#, "mode": "query"})).unwrap();
        assert!(not_x["hits"].as_array().unwrap().iter().any(|h| h["object_id"] == r1_id));

        let not_yageo = session.execute(SEARCH, &json!({"query": r#"field("manufacturer") != "Yageo""#, "mode": "query"})).unwrap();
        assert!(!not_yageo["hits"].as_array().unwrap().iter().any(|h| h["object_id"] == r1_id));

        // Stable ID `description` still resolves `description` directly, and display name `Vendor`
        // resolves `manufacturer` when no stable ID matches.
        let by_desc_id = session.execute(SEARCH, &json!({"query": r#"field("description") = "X""#, "mode": "query"})).unwrap();
        assert_eq!(by_desc_id["total_hits"], 1);
        assert_eq!(by_desc_id["hits"][0]["matches"][0]["field_id"], "description");

        let by_display = session.execute(SEARCH, &json!({"query": r#"field("Vendor") = "Yageo""#, "mode": "query"})).unwrap();
        assert_eq!(by_display["total_hits"], 1);
        assert_eq!(by_display["hits"][0]["matches"][0]["field_id"], "manufacturer");
    }

    /// `property(...)` only resolves known typed numeric properties with canonical units; an
    /// untyped hidden field captioned `height_nm` stays accessible only via `field(...)`.
    #[test]
    fn numeric_property_ignores_untyped_hidden_fields_and_keeps_typed_properties() {
        let mut session = multi_sheet_fixture();
        let main_sheet = session.project().unwrap().sheets().next().unwrap().target;
        let r1 = session.project().unwrap().for_sheet(main_sheet).unwrap().symbols()[0].clone();
        let rev = session.revision();
        session
            .apply(
                crate::part_instances::SET_FIELDS,
                &json!({
                    "expected_revision": rev,
                    "edits": [{
                        "component": r1.component_id(),
                        "fields": {
                            "description": {"name": "height_nm", "value": "123"}
                        }
                    }]
                }),
            )
            .unwrap();
        let rev = session.revision();
        session
            .apply(
                sheet_text::ADD,
                &json!({"sheet": main_sheet.id(), "text": "Typed height note", "x_nm": 0, "y_nm": -5_080_000, "expected_revision": rev}),
            )
            .unwrap();

        // Untyped hidden field captioned `height_nm` must never match `property("height_nm")`.
        let fake_eq = session.execute(SEARCH, &json!({"query": r#"property("height_nm") = 123"#, "mode": "query"})).unwrap();
        assert_eq!(fake_eq["total_hits"], 0);

        let fake_ne = session.execute(SEARCH, &json!({"query": r#"property("height_nm") != 123"#, "mode": "query"})).unwrap();
        assert_eq!(fake_ne["total_hits"], 1);
        assert_eq!(fake_ne["hits"][0]["kind"], "text");

        // The same hidden field remains searchable via `field("height_nm")`, reporting hidden metadata.
        let via_field = session.execute(SEARCH, &json!({"query": r#"field("height_nm") = "123""#, "mode": "query"})).unwrap();
        assert_eq!(via_field["total_hits"], 1);
        assert_eq!(via_field["hits"][0]["kind"], "symbol");
        assert_eq!(via_field["hits"][0]["matches"][0]["field_id"], "description");
        assert_eq!(via_field["hits"][0]["matches"][0]["hidden"], true);

        // Real typed numeric properties on notes and symbols still work.
        let note_height = session
            .execute(SEARCH, &json!({"query": format!(r#"property("height_nm") = {}"#, sheet_text::DEFAULT_HEIGHT_NM), "mode": "query"}))
            .unwrap();
        assert_eq!(note_height["total_hits"], 1);
        assert_eq!(note_height["hits"][0]["kind"], "text");
        assert_eq!(note_height["hits"][0]["matches"][0]["source"], "property");

        let by_coord = session.execute(SEARCH, &json!({"query": r#"kind = "symbol" and property("x_nm") >= 25400000"#, "mode": "query"})).unwrap();
        assert_eq!(by_coord["total_hits"], 6);
        let by_pins = session.execute(SEARCH, &json!({"query": r#"kind = "symbol" and property("pins") = 2"#, "mode": "query"})).unwrap();
        assert_eq!(by_pins["total_hits"], 12);
    }

    /// Byte-budgeted reports preserve a deterministic prefix, keep exact `total_hits`, avoid
    /// repeating the query string per hit, and account for JSON escaping and envelope overhead.
    #[test]
    fn search_budgets_reply_bytes_for_large_fields_and_long_boolean_queries() {
        let mut session = multi_sheet_fixture();
        let main_sheet = session.project().unwrap().sheets().next().unwrap().target;
        let symbols: Vec<_> = session.project().unwrap().for_sheet(main_sheet).unwrap().symbols().to_vec();
        let escaped_value = format!("A{}", "\"".repeat(200));
        let rev = session.revision();
        session
            .apply(
                crate::part_instances::SET_FIELDS,
                &json!({
                    "expected_revision": rev,
                    "edits": symbols.iter().map(|symbol| json!({
                        "component": symbol.component_id(),
                        "fields": {
                            "description": {"name": "Description", "value": escaped_value}
                        }
                    })).collect::<Vec<_>>()
                }),
            )
            .unwrap();

        let project = session.project().unwrap();
        let req = Request { query: "A".into(), mode: Mode::Text, case_sensitive: true, limit: MAX_RESULTS };
        let full = project.search_schematic(session.revision(), &req).unwrap();
        assert_eq!(full.total_hits, 4);
        assert_eq!(full.hits.len(), 4);
        assert!(!full.truncated);

        // Choose a budget that fits the envelope plus the first two escaped hits, not the third.
        let two_hits_report = Report { hits: full.hits[..2].to_vec(), truncated: true, ..full.clone() };
        let two_hits_frame = REPLY_ENVELOPE_BYTES + json_bytes(&two_hits_report) + 32;
        let bounded = project.search_schematic_within(session.revision(), &req, two_hits_frame).unwrap();
        assert_eq!(bounded.total_hits, 4);
        assert!(bounded.truncated);
        assert_eq!(bounded.hits, full.hits[..2]);
        assert!(REPLY_ENVELOPE_BYTES + serde_json::to_vec(&bounded).unwrap().len() <= two_hits_frame);

        // Whitespace-heavy boolean query with no positive predicate details never copies the query
        // into every hit and stays well inside the frame budget.
        let long_query = format!("true{}or false", "\t".repeat(9_000));
        assert!(long_query.len() <= query::MAX_QUERY_BYTES);
        let bool_req = Request { query: long_query.clone(), mode: Mode::Query, case_sensitive: false, limit: MAX_RESULTS };
        let boolean_report = project.search_schematic(session.revision(), &bool_req).unwrap();
        assert_eq!(boolean_report.parsed_mode, ParsedMode::Query);
        assert_eq!(boolean_report.total_hits, 12);
        assert_eq!(boolean_report.query, long_query);
        for hit in &boolean_report.hits {
            assert_eq!(hit.matches.len(), 1);
            assert_eq!(hit.matches[0].source, "query");
            assert_eq!(hit.matches[0].value, "matched");
        }
        assert!(REPLY_ENVELOPE_BYTES + serde_json::to_vec(&boolean_report).unwrap().len() <= MAX_REPLY_BYTES);
    }

    /// Strict query diagnostics preserve original UTF-8 byte offsets across leading multibyte
    /// whitespace and trailing spaces, while plain-text fallback still trims surrounding space.
    #[test]
    fn strict_query_diagnostics_preserve_original_utf8_byte_offsets() {
        let mut session = multi_sheet_fixture();

        // Missing quoted text after two leading spaces and one trailing space reports EOF byte 10.
        let trailing = "  value = ";
        assert_eq!(trailing.len(), 10);
        let expected_eof = query::parse(trailing).unwrap_err();
        assert_eq!(expected_eof.offset, 10);
        let err = session.execute(SEARCH, &json!({"query": trailing, "mode": "query"})).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams);
        assert!(err.to_string().contains(&expected_eof.to_string()), "{err}");
        assert!(err.to_string().contains("byte 10:"), "{err}");

        // Leading multibyte whitespace (U+3000 = 3 UTF-8 bytes) before an unknown selector or
        // unexpected token reports the original UTF-8 byte offset, not 0.
        let multibyte_field = "\u{3000}bogus = \"10k\"";
        let expected_field = query::parse(multibyte_field).unwrap_err();
        assert_eq!(expected_field.offset, 3);
        let err = session.execute(SEARCH, &json!({"query": multibyte_field, "mode": "query"})).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams);
        assert!(err.to_string().contains(&expected_field.to_string()), "{err}");
        assert!(err.to_string().contains("byte 3:"), "{err}");

        let multibyte_token = "\u{3000}  )";
        let expected_token = query::parse(multibyte_token).unwrap_err();
        assert_eq!(expected_token.offset, 5);
        let err = session.execute(SEARCH, &json!({"query": multibyte_token, "mode": "query"})).unwrap_err();
        assert!(err.to_string().contains(&expected_token.to_string()), "{err}");
        assert!(err.to_string().contains("byte 5:"), "{err}");

        // Valid queries with surrounding multibyte whitespace still parse in strict and Auto modes.
        let padded_query = "\u{3000}value = \"10k\"  ";
        for mode in ["query", "auto"] {
            let reply = session.execute(SEARCH, &json!({"query": padded_query, "mode": mode})).unwrap();
            assert_eq!(reply["parsed_mode"], "query");
            assert_eq!(reply["total_hits"], 12);
        }

        // Plain-text normalization remains separate: surrounding whitespace still matches `10k`.
        for mode in ["auto", "text"] {
            let reply = session.execute(SEARCH, &json!({"query": "  10k  ", "mode": mode})).unwrap();
            assert_eq!(reply["parsed_mode"], "text");
            assert_eq!(reply["total_hits"], 12);
        }

        // Blank queries remain rejected, and oversized whitespace hits the byte limit first.
        let blank_err = session.execute(SEARCH, &json!({"query": " \t\u{3000} ", "mode": "query"})).unwrap_err();
        assert_eq!(blank_err.code(), crate::error_codes::ErrorCode::InvalidParams);
        let oversized_err = session.execute(SEARCH, &json!({"query": " ".repeat(query::MAX_QUERY_BYTES + 1), "mode": "query"})).unwrap_err();
        assert_eq!(oversized_err.code(), crate::error_codes::ErrorCode::InvalidParams);
        assert!(oversized_err.to_string().contains(&query::MAX_QUERY_BYTES.to_string()), "{oversized_err}");
    }

    /// Two sheets share a global marker and contribute 63 local aliases each at that point.
    /// Plain searches need no graph, and a net predicate probes the sorted names logarithmically
    /// even when every candidate belongs to one group and only a short prefix is retained.
    #[test]
    fn cross_sheet_alias_search_borrows_names_only_for_net_predicates() {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let rev = session.revision();
        session.apply(sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":rev})).unwrap();
        let sheets: Vec<_> = session.project().unwrap().sheets().map(|sheet| sheet.target.id()).collect();
        for (index, sheet) in sheets.iter().enumerate() {
            for i in 0..64 {
                let (style, name) = if i == 0 { ("global", "COMMON".to_owned()) } else { ("local", format!("LOCAL_{index}_{i:02}")) };
                let params = json!({"sheet":sheet,"name":name,"style":style,"x_nm":0,"y_nm":0,"expected_revision":session.revision()});
                session.apply(net_labels::ADD, &params).unwrap();
            }
        }
        let project = session.project().unwrap();
        let run = |query: &str, mode, limit| {
            GRAPH_REQUESTS.set(0);
            CLASS_REQUESTS.set(0);
            ALIAS_COMPARISONS.set(0);
            let request = Request { query: query.into(), mode, limit, ..Request::default() };
            project.search_schematic(session.revision(), &request).unwrap()
        };
        for (query, mode, total) in [
            ("missing", Mode::Auto, 0),
            ("LOCAL_1_63", Mode::Text, 1),
            (r#"kind = "net_label""#, Mode::Query, 128),
            (r#"net = "LOCAL_1_63""#, Mode::Text, 0),
        ] {
            assert_eq!(run(query, mode, 5).total_hits, total);
            assert_eq!((GRAPH_REQUESTS.get(), CLASS_REQUESTS.get(), ALIAS_COMPARISONS.get()), (0, 0, 0));
        }
        let full = run(r#"net = "LOCAL_1_63""#, Mode::Auto, MAX_RESULTS);
        assert_eq!(full.total_hits, 128);
        assert_eq!(full.hits[0].sheet, sheets[0]);
        assert_eq!(full.hits[127].sheet, sheets[1]);
        assert_eq!((GRAPH_REQUESTS.get(), CLASS_REQUESTS.get()), (1, 0));
        assert!((1..=128 * 8).contains(&ALIAS_COMPARISONS.get()));
        let prefix = run(r#"net = "LOCAL_1_63""#, Mode::Query, 5);
        assert!(prefix.truncated);
        assert_eq!(prefix.total_hits, 128);
        assert_eq!(prefix.hits, full.hits[..5]);
        let absent = run(r#"not (false or net != "missing")"#, Mode::Query, 5);
        assert_eq!(absent.total_hits, 0);
        assert!((128..=128 * 8).contains(&ALIAS_COMPARISONS.get()));
        assert_eq!(run(r#"net_class = """#, Mode::Query, 5).total_hits, 128);
        assert_eq!((GRAPH_REQUESTS.get(), CLASS_REQUESTS.get(), ALIAS_COMPARISONS.get()), (0, 1, 0));
    }

    /// A dangling wire stub has a connectivity group without a real net name; structured `net`
    /// queries must never match its display-only `"Unconnected"` fallback, while preserving both
    /// real generated net names and authored nets literally named `"Unconnected"`.
    #[test]
    fn dangling_wire_stub_does_not_match_unconnected_net_name() {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let root = session.project().unwrap().sheet_target();
        for x_nm in [0, 30_480_000, 60_960_000] {
            let rev = session.revision();
            session.apply(PLACE_RESISTOR, &json!({"sheet": root.id(), "x_nm": x_nm, "y_nm": 0, "expected_revision": rev})).unwrap();
        }
        let symbols: Vec<_> = session.project().unwrap().for_sheet(root).unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
        let pin = |s: &Session, symbol: &str, number: &str| {
            let projection = s.project().unwrap().for_sheet(root).unwrap();
            let placed = projection.symbols().iter().find(|placed| placed.id() == symbol).unwrap();
            placed.terminals()[placed.unit_definition().pin_index(number).unwrap()]
        };
        let at = |s: &Session, end: WireEndpoint| s.project().unwrap().for_sheet(root).unwrap().endpoint_position(end).unwrap();

        // R1.2 gets a wire that leaves the part and ends in free space (unnamed placeholder stub).
        let stub_pin = pin(&session, &symbols[0], "2");
        let stub = WireEndpoint::Terminal(stub_pin);
        let start = at(&session, stub);
        let centre = session.project().unwrap().for_sheet(root).unwrap().symbols()[0].position;
        let away = if start.x_nm < centre.x_nm { -7_620_000 } else { 7_620_000 };
        let rev = session.revision();
        let stub_wire = json!({
            "sheet": root.id(),
            "from": stub.inspect(),
            "to": {"x_nm": start.x_nm + away, "y_nm": start.y_nm},
            "bends": [],
            "expected_revision": rev,
        });
        session.apply_fixture(crate::DRAW_WIRE, &stub_wire).unwrap();

        // Confirm R1.2 belongs to an unnamed connectivity group whose display fallback is `Unconnected`.
        {
            let projected = session.project().unwrap().for_sheet(root).unwrap();
            let connectivity = projected.connectivity();
            let index = connectivity.net_index_for(stub_pin).unwrap();
            assert_eq!(connectivity.borrowed_net_name(index), None);
            assert_eq!(connectivity.net_name(index), "Unconnected");
        }

        let symbol_ids = |reply: &Value| -> Vec<String> {
            reply["hits"].as_array().unwrap().iter().map(|hit| hit["object_id"].as_str().unwrap().to_owned()).collect()
        };

        // Component Table must agree with Find on the same connectivity, not on display strings.
        let components = |session: &Session, query: &str| {
            let project = session.project().unwrap();
            let rows = project.component_rows();
            project.filter_component_rows(&rows, query).unwrap().into_iter().map(|i| rows[i].reference.clone()).collect::<Vec<_>>()
        };
        assert!(components(&session, r#"net = "Unconnected""#).is_empty());
        assert_eq!(components(&session, r#"net != "Unconnected""#), ["R1", "R2", "R3"]);
        assert_eq!(components(&session, r#"net = """#), ["R1", "R2", "R3"]);

        // Before adding labels literally named `Unconnected`, equality finds none and inequality finds all three.
        let before_eq = session.execute(SEARCH, &json!({"query": r#"kind = "symbol" and net = "Unconnected""#, "mode": "query"})).unwrap();
        assert_eq!(before_eq["total_hits"], 0);
        let unnamed = session.execute(SEARCH, &json!({"query": r#"net = """#, "mode": "query"})).unwrap();
        assert_eq!(symbol_ids(&unnamed), symbols);
        let before_ne = session.execute(SEARCH, &json!({"query": r#"kind = "symbol" and net != "Unconnected""#, "mode": "query"})).unwrap();
        assert_eq!(symbol_ids(&before_ne), symbols);
        let before_text = session.execute(SEARCH, &json!({"query": "Unconnected", "mode": "text"})).unwrap();
        assert_eq!(before_text["total_hits"], 0);

        // R2.2 and R3.1 share local labels literally named `Unconnected`.
        for end in [WireEndpoint::Terminal(pin(&session, &symbols[1], "2")), WireEndpoint::Terminal(pin(&session, &symbols[2], "1"))] {
            let point = at(&session, end);
            let rev = session.revision();
            let params = json!({
                "sheet": root.id(),
                "name": "Unconnected",
                "style": "local",
                "x_nm": point.x_nm,
                "y_nm": point.y_nm,
                "expected_revision": rev,
            });
            session.apply(net_labels::ADD, &params).unwrap();
        }

        let eq = session.execute(SEARCH, &json!({"query": r#"kind = "symbol" and net = "Unconnected""#, "mode": "query"})).unwrap();
        assert_eq!(symbol_ids(&eq), vec![symbols[1].clone(), symbols[2].clone()]);
        let ne = session.execute(SEARCH, &json!({"query": r#"kind = "symbol" and net != "Unconnected""#, "mode": "query"})).unwrap();
        assert_eq!(symbol_ids(&ne), vec![symbols[0].clone()]);
        assert_eq!(components(&session, r#"net = "Unconnected""#), ["R2", "R3"]);
        assert_eq!(components(&session, r#"net != "Unconnected""#), ["R1"]);
        assert_eq!(components(&session, r#"net = """#), ["R1"]);
        let after_text = session.execute(SEARCH, &json!({"query": "Unconnected", "mode": "text"})).unwrap();
        assert_eq!(after_text["total_hits"], 2);
        assert!(after_text["hits"].as_array().unwrap().iter().all(|hit| hit["kind"] == "net_label"));

        // Real generated net names (two wired terminals with no label) remain searchable.
        let r1_p1_pin = pin(&session, &symbols[0], "1");
        let r1_p1 = WireEndpoint::Terminal(r1_p1_pin);
        let r2_p1 = WireEndpoint::Terminal(pin(&session, &symbols[1], "1"));
        let rev = session.revision();
        let wire_params = json!({"sheet": root.id(), "from": r1_p1.inspect(), "to": r2_p1.inspect(), "expected_revision": rev});
        session.apply_fixture(crate::CONNECT_PINS, &wire_params).unwrap();
        let generated_name = {
            let projected = session.project().unwrap().for_sheet(root).unwrap();
            let connectivity = projected.connectivity();
            let index = connectivity.net_index_for(r1_p1_pin).unwrap();
            connectivity.borrowed_net_name(index).unwrap().to_owned()
        };
        assert_ne!(generated_name, "Unconnected");
        let gen_query = format!(r#"kind = "symbol" and net = "{generated_name}""#);
        assert_eq!(components(&session, &gen_query), ["R1", "R2"]);
        assert!(components(&session, r#"net = """#).is_empty());
        assert_eq!(components(&session, r#"net != "Unconnected""#), ["R1"]);
        let by_generated = session.execute(SEARCH, &json!({"query": gen_query, "mode": "query"})).unwrap();
        assert_eq!(symbol_ids(&by_generated), vec![symbols[0].clone(), symbols[1].clone()]);
        // Adding a generated net on R1.1 still never makes R1.2's dangling stub match `Unconnected`.
        let eq_after = session.execute(SEARCH, &json!({"query": r#"kind = "symbol" and net = "Unconnected""#, "mode": "query"})).unwrap();
        assert_eq!(symbol_ids(&eq_after), vec![symbols[1].clone(), symbols[2].clone()]);
        let ne_after = session.execute(SEARCH, &json!({"query": r#"kind = "symbol" and net != "Unconnected""#, "mode": "query"})).unwrap();
        assert_eq!(symbol_ids(&ne_after), vec![symbols[0].clone()]);
    }

    /// `net_class` structured queries match classified symbols, net labels, hierarchical ports,
    /// and parent sheet symbols (and exclude them from `net_class != "..."` and `net_class = ""`),
    /// including projects whose only classified nets are standalone label-only or port-only nets.
    #[test]
    fn net_class_query_matches_symbols_labels_ports_and_sheet_symbols() {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let root = session.project().unwrap().sheet_target();

        // Create two child sheets so the root sheet has one classified and one unclassified sheet symbol.
        let rev = session.revision();
        let params = json!({"sheet": root.id(), "name": "PowerStage", "x_nm": 40_640_000, "y_nm": 0, "expected_revision": rev});
        session.apply(hierarchy::CREATE_CHILD, &params).unwrap();
        let rev = session.revision();
        let params = json!({"sheet": root.id(), "name": "AuxStage", "x_nm": 40_640_000, "y_nm": 30_480_000, "expected_revision": rev});
        session.apply(hierarchy::CREATE_CHILD, &params).unwrap();
        let power_sheet = session.project().unwrap().sheets().find(|s| s.name == "PowerStage").unwrap().target;
        let aux_sheet = session.project().unwrap().sheets().find(|s| s.name == "AuxStage").unwrap().target;

        // Place hierarchical ports on PowerStage (classified) and AuxStage (unclassified).
        let rev = session.revision();
        let params = json!({"sheet": power_sheet.id(), "name": "VIN", "direction": "input", "x_nm": 0, "y_nm": 0, "expected_revision": rev});
        session.apply(hierarchy::ADD_LABEL, &params).unwrap();
        let rev = session.revision();
        let params = json!({"sheet": aux_sheet.id(), "name": "AUX_SIG", "direction": "input", "x_nm": 0, "y_nm": 0, "expected_revision": rev});
        session.apply(hierarchy::ADD_LABEL, &params).unwrap();

        // Place two resistors on root: R1 connects to the PowerStage VIN sheet pin and a local net label;
        // R2 stays unclassified alongside an unclassified net label.
        for y_nm in [0, 30_480_000] {
            let rev = session.revision();
            session.apply(PLACE_RESISTOR, &json!({"sheet": root.id(), "x_nm": 0, "y_nm": y_nm, "expected_revision": rev})).unwrap();
        }
        let root_symbols: Vec<_> = session.project().unwrap().for_sheet(root).unwrap().symbols().iter().map(|s| s.id()).collect();
        let r1_pin2 = {
            let proj = session.project().unwrap().for_sheet(root).unwrap();
            let r1 = &proj.symbols()[0];
            WireEndpoint::Terminal(r1.terminals()[r1.unit_definition().pin_index("2").unwrap()])
        };
        let vin_port_id = session.project().unwrap().for_sheet(power_sheet).unwrap().labels[0].id;
        let vin_sheet_pin = WireEndpoint::SheetPin(vin_port_id);
        let r1_pin2_at = session.project().unwrap().for_sheet(root).unwrap().endpoint_position(r1_pin2).unwrap();
        let vin_pin_at = session.project().unwrap().for_sheet(root).unwrap().endpoint_position(vin_sheet_pin).unwrap();
        let bends = if r1_pin2_at.x_nm != vin_pin_at.x_nm && r1_pin2_at.y_nm != vin_pin_at.y_nm {
            vec![Point { x_nm: r1_pin2_at.x_nm, y_nm: vin_pin_at.y_nm }]
        } else {
            Vec::new()
        };
        let rev = session.revision();
        let params = json!({
            "sheet": root.id(),
            "from": r1_pin2.inspect(),
            "to": vin_sheet_pin.inspect(),
            "bends": bends,
            "expected_revision": rev,
        });
        session.apply_fixture(crate::DRAW_WIRE, &params).unwrap();

        let rev = session.revision();
        let params = json!({
            "sheet": root.id(),
            "name": "PWR_BUS",
            "style": "local",
            "x_nm": r1_pin2_at.x_nm,
            "y_nm": r1_pin2_at.y_nm,
            "expected_revision": rev,
        });
        session.apply(net_labels::ADD, &params).unwrap();
        let rev = session.revision();
        let params = json!({
            "sheet": root.id(),
            "name": "SIG_LOCAL",
            "style": "local",
            "x_nm": 15_240_000,
            "y_nm": 30_480_000,
            "expected_revision": rev,
        });
        session.apply(net_labels::ADD, &params).unwrap();

        // Create and assign net class "Power" to the VIN / PWR_BUS net.
        let rev = session.revision();
        session.apply(crate::net_classes::CREATE, &json!({"name": "Power", "rules": {}, "expected_revision": rev})).unwrap();
        let power_class = session.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "Power").unwrap().id;
        let power_target = session.project().unwrap().net_class_target_for_endpoint(root, r1_pin2).unwrap().unwrap();
        let rev = session.revision();
        let params = json!({"target": power_target, "classes": [power_class], "expected_revision": rev});
        session.apply(crate::nets::SET_CLASSES, &params).unwrap();

        let hit_ids = |reply: &Value| -> BTreeSet<(String, String)> {
            reply["hits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|hit| (hit["kind"].as_str().unwrap().to_owned(), hit["object_id"].as_str().unwrap().to_owned()))
                .collect()
        };
        let pwr_label_id = session.project().unwrap().for_sheet(root).unwrap().net_labels()[0].object_id();
        let sig_label_id = session.project().unwrap().for_sheet(root).unwrap().net_labels()[1].object_id();
        let power_block_id = format!("sheet-symbol-{}", session.project().unwrap().for_sheet(root).unwrap().subsheets[0].id);
        let aux_block_id = format!("sheet-symbol-{}", session.project().unwrap().for_sheet(root).unwrap().subsheets[1].id);
        let vin_port_obj = format!("label-{vin_port_id}");
        let aux_port_obj = format!("label-{}", session.project().unwrap().for_sheet(aux_sheet).unwrap().labels[0].id);

        // `net_class = "Power"` matches all four connected kinds: symbol, net_label, sheet_symbol, and port.
        let eq = session.execute(SEARCH, &json!({"query": r#"net_class = "Power""#, "mode": "query"})).unwrap();
        assert_eq!(eq["total_hits"], 4);
        assert_eq!(
            hit_ids(&eq),
            BTreeSet::from([
                ("symbol".into(), root_symbols[0].clone()),
                ("net_label".into(), pwr_label_id.clone()),
                ("sheet_symbol".into(), power_block_id.clone()),
                ("port".into(), vin_port_obj.clone()),
            ])
        );

        let expected_by_kind = [
            ("symbol", root_symbols[0].as_str()),
            ("net_label", pwr_label_id.as_str()),
            ("port", vin_port_obj.as_str()),
            ("sheet_symbol", power_block_id.as_str()),
        ];
        for (kind, expected_id) in expected_by_kind {
            let query = format!(r#"kind = "{kind}" and net_class = "Power""#);
            let reply = session.execute(SEARCH, &json!({"query": query, "mode": "query"})).unwrap();
            assert_eq!(reply["total_hits"], 1, "{query}");
            assert_eq!(reply["hits"][0]["object_id"], expected_id);
            assert!(reply["hits"][0]["matches"].as_array().unwrap().iter().any(|m| m["source"] == "net_class" && m["value"] == "Power"));
        }

        // The same borrowed network reaches a terminal, label, sheet pin and child port.
        let combined = session.execute(SEARCH, &json!({"query": r#"net = "PWR_BUS" and net_class = "Power""#})).unwrap();
        assert_eq!(hit_ids(&combined), hit_ids(&eq));

        // `net_class != "Power"` and `net_class = ""` match only the unclassified objects.
        let expected_unclassified = BTreeSet::from([
            ("symbol".into(), root_symbols[1].clone()),
            ("net_label".into(), sig_label_id),
            ("sheet_symbol".into(), aux_block_id),
            ("port".into(), aux_port_obj),
        ]);
        let ne = session.execute(SEARCH, &json!({"query": r#"net_class != "Power""#, "mode": "query"})).unwrap();
        assert_eq!(hit_ids(&ne), expected_unclassified);
        let empty = session.execute(SEARCH, &json!({"query": r#"net_class = """#, "mode": "query"})).unwrap();
        assert_eq!(hit_ids(&empty), expected_unclassified);
        assert_eq!(root_symbols.len(), 2);

        // Standalone label-only and port-only classified nets work even when zero terminals are classified.
        let mut no_terminals = Session::default();
        no_terminals.apply("project.new", &json!({})).unwrap();
        let top = no_terminals.project().unwrap().sheet_target();
        let rev = no_terminals.revision();
        let params = json!({"sheet": top.id(), "name": "AnalogBlock", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": rev});
        no_terminals.apply(hierarchy::CREATE_CHILD, &params).unwrap();
        let analog_sheet = no_terminals.project().unwrap().sheets().find(|s| s.name == "AnalogBlock").unwrap().target;

        let rev = no_terminals.revision();
        let params = json!({"sheet": top.id(), "name": "ISO_PWR", "style": "local", "x_nm": 0, "y_nm": 0, "expected_revision": rev});
        no_terminals.apply(net_labels::ADD, &params).unwrap();
        let rev = no_terminals.revision();
        let params = json!({
            "sheet": top.id(),
            "name": "UNCLASSIFIED_LBL",
            "style": "local",
            "x_nm": 0,
            "y_nm": 12_700_000,
            "expected_revision": rev,
        });
        no_terminals.apply(net_labels::ADD, &params).unwrap();
        let rev = no_terminals.revision();
        let params = json!({"sheet": analog_sheet.id(), "name": "ISO_PORT", "direction": "passive", "x_nm": 0, "y_nm": 0, "expected_revision": rev});
        no_terminals.apply(hierarchy::ADD_LABEL, &params).unwrap();

        let rev = no_terminals.revision();
        no_terminals.apply(crate::net_classes::CREATE, &json!({"name": "Analog", "rules": {}, "expected_revision": rev})).unwrap();
        let analog_class = no_terminals.project().unwrap().net_classes().definitions[0].id;
        let iso_label_id = no_terminals.project().unwrap().for_sheet(top).unwrap().net_labels()[0].id;
        let iso_port_id = no_terminals.project().unwrap().for_sheet(analog_sheet).unwrap().labels[0].id;
        for (sheet, endpoint) in [(top, WireEndpoint::NetLabel(iso_label_id)), (analog_sheet, WireEndpoint::Label(iso_port_id))] {
            let target = no_terminals.project().unwrap().net_class_target_for_endpoint(sheet, endpoint).unwrap().unwrap();
            let rev = no_terminals.revision();
            let params = json!({"target": target, "classes": [analog_class], "expected_revision": rev});
            no_terminals.apply(crate::nets::SET_CLASSES, &params).unwrap();
        }
        assert!(no_terminals.project().unwrap().classified_terminals().unwrap().is_empty());

        let hit_labels = |reply: &Value| -> BTreeSet<(String, String)> {
            reply["hits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|hit| (hit["kind"].as_str().unwrap().to_owned(), hit["label"].as_str().unwrap().to_owned()))
                .collect()
        };
        let eq_analog = no_terminals.execute(SEARCH, &json!({"query": r#"net_class = "Analog""#, "mode": "query"})).unwrap();
        assert_eq!(
            hit_labels(&eq_analog),
            BTreeSet::from([
                ("net_label".into(), "ISO_PWR".into()),
                ("sheet_symbol".into(), "AnalogBlock".into()),
                ("port".into(), "ISO_PORT".into()),
            ])
        );
        let ne_analog = no_terminals.execute(SEARCH, &json!({"query": r#"net_class != "Analog""#, "mode": "query"})).unwrap();
        assert_eq!(hit_labels(&ne_analog), BTreeSet::from([("net_label".into(), "UNCLASSIFIED_LBL".into())]));
        let empty_analog = no_terminals.execute(SEARCH, &json!({"query": r#"net_class = """#, "mode": "query"})).unwrap();
        assert_eq!(hit_labels(&empty_analog), BTreeSet::from([("net_label".into(), "UNCLASSIFIED_LBL".into())]));
    }

    #[test]
    fn execute_evaluates_schematic_search_once_and_preserves_apply_and_validation() {
        let take_evals = || SEARCH_EVALUATIONS.with(|count| count.replace(0));
        take_evals();

        // No open project fails during validation without scanning.
        let mut empty = Session::default();
        let err = empty.execute(SEARCH, &json!({"query": "10k"})).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(_)), "expected Unavailable, got {err:?}");
        assert_eq!(take_evals(), 0);

        // Invalid parameters fail during validation without scanning.
        let mut session = multi_sheet_fixture();
        let rev = session.revision();
        let err = session.execute(SEARCH, &json!({"query": "   "})).unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(_)), "expected InvalidParams, got {err:?}");
        assert_eq!(take_evals(), 0);

        // `Session::execute` short-circuits before `apply_observed` and evaluates the search once.
        let reply = session.execute(SEARCH, &json!({"query": "10k"})).unwrap();
        assert_eq!(reply["total_hits"], 12);
        assert_eq!(session.revision(), rev);
        assert_eq!(take_evals(), 1);

        // Read-only scope executes the same single-pass path.
        let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
        reader.open_snapshot(session.snapshot().unwrap());
        let ro_reply = reader.execute(SEARCH, &json!({"query": "10k"})).unwrap();
        assert_eq!(ro_reply["total_hits"], 12);
        assert_eq!(take_evals(), 1);

        // Direct `Session::apply` callers remain supported and evaluate once.
        assert_eq!(session.apply(SEARCH, &json!({"query": "10k"})).unwrap(), rev);
        assert_eq!(take_evals(), 1);
    }
}
