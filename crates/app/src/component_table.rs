//! Project-wide component table: one row per physical component (or toggleable grouped rows of
//! identical parts) from `part.inspect_fields`, display-only text or object-query filtering and
//! sorting, direct per-cell inline editing, multi-cell spreadsheet range paste, and grouped
//! selection edits — all previewed via `part.set_fields` (`dry_run`) and committed as one undo
//! step.
use crate::{Dialog, PcbApp, ViewId};
use egui::{Event, Key, Modifiers};
use pcbcraft_chrome::{
    automation, controls,
    library_workspace::{self as tables, ChoiceCell, ColumnSort, SelectableEditTable, TableEntry},
    properties, shell,
};
use pcbcraft_engine::{
    Project,
    library::parts::PadIds,
    part_instances::{ComponentFilterError, ComponentIdentity, ComponentRow, SET_FIELDS},
    schematic::{
        fields::{self, STANDARD},
        navigation,
    },
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Standard fields shown as their own columns, after reference, value and footprint.
const FIXED_FIELDS: [(&str, &str); 3] = [("manufacturer", "Manufacturer"), ("manufacturer_part_number", "Part number"), ("datasheet", "Datasheet")];

/// Maximum clipboard bytes parsed for a multi-cell spreadsheet paste (1 MiB).
pub(crate) const MAX_PASTE_BYTES: usize = 1_048_576;
/// Maximum rows accepted in one pasted spreadsheet range (matches `part.set_fields`'s 4,096 cap).
pub(crate) const MAX_PASTE_ROWS: usize = 4096;
/// Maximum columns accepted in one pasted spreadsheet range.
pub(crate) const MAX_PASTE_COLS: usize = 128;
/// Maximum total cells accepted in one pasted spreadsheet range.
pub(crate) const MAX_PASTE_CELLS: usize = 16_384;

/// How the filter box filters component rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FilterMode {
    /// Plain case-insensitive multi-word substring filter across shown columns.
    #[default]
    Text,
    /// Strict `pcbcraft_engine::query` predicate filter; syntax errors are shown explicitly.
    Query,
    /// Try `pcbcraft_engine::query` first; fall back to plain substring filtering when not a query.
    Auto,
}

impl FilterMode {
    fn key(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Query => "query",
            Self::Auto => "auto",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "query" => Self::Query,
            "auto" => Self::Auto,
            _ => Self::Text,
        }
    }
}

/// What one column shows and what an edit of it writes.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Column {
    Reference,
    Quantity,
    Value,
    Footprint,
    /// A standard field by stable ID.
    Standard(&'static str),
    /// Other fields grouped by name, case-insensitively: custom fields have their own ID per part.
    Named(String),
}

impl Column {
    fn edit_text<'a>(&self, text: &'a str) -> &'a str {
        match self {
            Self::Reference | Self::Value => text.trim(),
            Self::Standard(_) | Self::Named(_) | Self::Footprint | Self::Quantity => text,
        }
    }

    /// Stable column key. Unlike the label it tells a custom field apart from a standard column
    /// with the same header.
    fn key(&self) -> String {
        match self {
            Self::Reference => "reference".into(),
            Self::Quantity => "qty".into(),
            Self::Value => "value".into(),
            Self::Footprint => "footprint".into(),
            Self::Standard(id) => format!("field:{id}"),
            Self::Named(name) => format!("named:{}", name.to_lowercase()),
        }
    }

    /// The header text, which is also the field choice's readable name.
    fn label(&self) -> String {
        match self {
            Self::Reference => "Reference".into(),
            Self::Quantity => "Qty".into(),
            Self::Value => "Value".into(),
            Self::Footprint => "Footprint".into(),
            Self::Standard(id) => FIXED_FIELDS.iter().chain(&STANDARD).find(|(key, _)| key == id).map_or(*id, |(_, name)| *name).into(),
            Self::Named(name) => custom_label(name),
        }
    }

    /// The cell text of `row`; an absent field or assignment is empty.
    fn cell<'a>(&self, row: &'a ComponentRow) -> &'a str {
        match self {
            Self::Reference => &row.reference,
            Self::Quantity => "1",
            Self::Value => &row.value,
            Self::Footprint => row.footprint.as_ref().map_or("", |footprint| footprint.name.as_str()),
            Self::Standard(id) => row.fields.get(*id).map_or("", |field| field.value.as_str()),
            Self::Named(name) => named(row, name).map_or("", |(_, field)| field.value.as_str()),
        }
    }

    /// Whether this column can ever be edited. `Quantity` is derived from group membership.
    fn is_editable(&self, grouped_multi: bool) -> bool {
        match self {
            Self::Quantity => false,
            Self::Reference => !grouped_multi,
            Self::Value | Self::Footprint | Self::Standard(_) | Self::Named(_) => true,
        }
    }
}

/// A custom field's readable name, marked when a standard column has the same name so the
/// header, the field choice and the preview tell the two apart.
fn custom_label(name: &str) -> String {
    let lower = name.to_lowercase();
    if FIXED_FIELDS.iter().chain(&STANDARD).any(|(_, label)| label.to_lowercase() == lower) {
        format!("{name} (custom field)")
    } else {
        name.to_owned()
    }
}

/// The custom field of `row` with this name, compared without case the way `columns` groups
/// names and the engine refuses duplicates.
fn named<'a>(row: &'a ComponentRow, name: &str) -> Option<(&'a String, &'a fields::Field)> {
    let name = name.to_lowercase();
    row.fields.iter().find(|(id, field)| !STANDARD.iter().any(|(key, _)| key == id) && field.name.to_lowercase() == name)
}

/// Editable data columns in project order: fixed columns, then Description when any part has one,
/// then every custom field name in natural order.
fn data_columns(rows: &[ComponentRow]) -> Vec<Column> {
    let mut columns = vec![Column::Reference, Column::Value, Column::Footprint];
    columns.extend(FIXED_FIELDS.iter().map(|(id, _)| Column::Standard(id)));
    if rows.iter().any(|row| row.fields.contains_key("description")) {
        columns.push(Column::Standard("description"));
    }
    let mut names = BTreeMap::new();
    for (id, field) in rows.iter().flat_map(|row| &row.fields) {
        if !STANDARD.iter().any(|(key, _)| key == id) {
            names.entry(field.name.to_lowercase()).or_insert_with(|| field.name.clone());
        }
    }
    let mut names: Vec<_> = names.into_values().collect();
    names.sort_by(|a, b| pcbcraft_engine::authoring::natural_cmp(a, b));
    columns.extend(names.into_iter().map(Column::Named));
    columns
}

/// Display columns for the table: adds a derived `Qty` column right after `Reference` when
/// grouped-component rows mode is active.
fn display_columns(data: &[Column], grouped: bool) -> Vec<Column> {
    if !grouped {
        return data.to_vec();
    }
    let mut cols = Vec::with_capacity(data.len() + 1);
    for col in data {
        cols.push(col.clone());
        if *col == Column::Reference {
            cols.push(Column::Quantity);
        }
    }
    cols
}

/// Staged inline/pasted edit for one `(component_id, column_key)` cell.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingValue {
    Text(String),
    /// Footprint catalog key (`library/definition/revision`) and display label.
    Footprint {
        key: String,
        label: String,
    },
}

impl PendingValue {
    fn bytes(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Footprint { key, label } => key.len().saturating_add(label.len()),
        }
    }
}

/// An inline draft belongs to a physical part, not a display index. Capture the revision on
/// entry, before the user has had a chance to type over a concurrent edit.
#[derive(Debug)]
struct Draft {
    component: String,
    column: Column,
    value: String,
    revision: u64,
    opening: bool,
    /// A context-menu edit previews the selection instead of committing one cell on Enter.
    selection: bool,
}

enum Operation {
    Set(u64),
    Fill,
    Replace,
    Inline(Draft),
}

/// What a preview was made from so any change to targets, fields, or staged cell edits drops a
/// stale preview before Apply.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PreviewInputs {
    Bulk {
        targets: Vec<String>,
        anchor: Option<String>,
        filter: String,
        field: String,
        value: String,
        footprint: String,
        find: String,
        replacement: String,
    },
    Cells {
        pending: BTreeMap<(String, String), PendingValue>,
        visible_components: Vec<String>,
    },
}

/// A dry-run reply held for review, with the exact rows and revision Apply submits and the
/// inputs it was made from.
#[derive(Debug)]
struct Preview {
    edits: Value,
    revision: u64,
    changes: Vec<Value>,
    inputs: PreviewInputs,
}

/// Active inline cell editor for one displayed row and column.
#[derive(Clone, Debug, PartialEq, Eq)]
struct InlineEdit {
    row_key: String,
    col_key: String,
    /// Working text buffer for text cells.
    draft: String,
    /// Initial text when the editor opened, used to detect unchanged commits.
    initial_draft: String,
    /// Whether the opened grouped cell had differing member values before editing.
    mixed: bool,
    /// Whether the user explicitly edited the text buffer since opening.
    touched: bool,
    /// Focus/open the widget on its first frame.
    just_opened: bool,
}

/// Displayed text and state for one table cell.
struct CellDisplay {
    text: String,
    modified: bool,
    mixed: bool,
}

/// One displayed row in the table: either a single physical component or a group of identical
/// components sharing value, footprint and all component fields.
struct DisplayRow<'a> {
    /// Stable row identity (`component-N` when ungrouped; `group:<first component-N>` when grouped).
    key: String,
    /// Natural-ordered physical components represented by this row (always non-empty).
    members: Vec<&'a ComponentRow>,
    /// Display string for the Reference column (`R1` or `R1, R2, R3`).
    references: String,
    /// Display string for the Qty column (`"1"`, `"3"`, ...).
    quantity: String,
}

impl<'a> DisplayRow<'a> {
    fn representative(&self) -> &'a ComponentRow {
        self.members[0]
    }

    fn is_multi(&self) -> bool {
        self.members.len() > 1
    }

    fn member_footprint_key(member: &ComponentRow, col_key: &str, pending: &BTreeMap<(String, String), PendingValue>) -> Option<String> {
        if let Some(staged) = pending.get(&(member.component.clone(), col_key.to_owned())) {
            match staged {
                PendingValue::Footprint { key, .. } => Some(key.clone()),
                PendingValue::Text(_) => None,
            }
        } else {
            member.footprint.as_ref().map(|fp| footprint_key(&fp.library, &fp.definition, fp.definition_revision))
        }
    }

    /// Footprint key shared by every member of this row, or `None` when unassigned or mixed.
    fn uniform_footprint_key(&self, col_key: &str, pending: &BTreeMap<(String, String), PendingValue>) -> Option<String> {
        let mut members = self.members.iter();
        let first = Self::member_footprint_key(members.next()?, col_key, pending)?;
        members.all(|m| Self::member_footprint_key(m, col_key, pending).as_deref() == Some(first.as_str())).then_some(first)
    }

    /// Cell text and state for `column`, applying any staged pending edits for the row's members.
    fn cell_display(&self, column: &Column, pending: &BTreeMap<(String, String), PendingValue>) -> CellDisplay {
        match column {
            Column::Quantity => CellDisplay { text: self.quantity.clone(), modified: false, mixed: false },
            Column::Reference if self.is_multi() => CellDisplay { text: self.references.clone(), modified: false, mixed: false },
            _ => {
                let col_key = column.key();
                let mut values = Vec::with_capacity(self.members.len());
                let mut modified = false;
                for member in &self.members {
                    if let Some(staged) = pending.get(&(member.component.clone(), col_key.clone())) {
                        modified = true;
                        let text = match staged {
                            PendingValue::Text(t) => t.clone(),
                            PendingValue::Footprint { label, .. } => label.clone(),
                        };
                        values.push(text);
                    } else {
                        values.push(column.cell(member).to_owned());
                    }
                }
                let first = values.first().cloned().unwrap_or_default();
                if values.iter().all(|v| v == &first) {
                    CellDisplay { text: first, modified, mixed: false }
                } else {
                    CellDisplay { text: "(varies)".into(), modified, mixed: true }
                }
            }
        }
    }
}

/// Sparse grouping key for identical parts: engine-provided symbol and pinned part-selection
/// identity, exact value, tolerance, assigned footprint identity, and only the component's own
/// non-empty fields (excluding Reference). Avoids materializing a component-by-column matrix.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct GroupKey {
    identity: ComponentIdentity,
    value: String,
    tolerance: Option<String>,
    footprint: Option<(String, String, u32)>,
    fields: BTreeMap<String, String>,
}

fn group_key(row: &ComponentRow) -> GroupKey {
    let mut fields = BTreeMap::new();
    for (id, field) in &row.fields {
        if field.value.is_empty() {
            continue;
        }
        let key = if STANDARD.iter().any(|(std_id, _)| std_id == id) { format!("s:{id}") } else { format!("c:{}", field.name.to_lowercase()) };
        fields.insert(key, field.value.clone());
    }
    GroupKey {
        identity: row.identity.clone(),
        value: row.value.clone(),
        tolerance: row.tolerance.clone(),
        footprint: row.footprint.as_ref().map(|fp| (fp.library.clone(), fp.definition.clone(), fp.definition_revision)),
        fields,
    }
}

/// Build displayed rows from filtered physical components. When `grouped` is true, identical parts
/// collapse into one editable row whose References list joins members in natural order.
fn build_display_rows<'a>(filtered: &[&'a ComponentRow], grouped: bool) -> Vec<DisplayRow<'a>> {
    if !grouped {
        return filtered
            .iter()
            .map(|&row| DisplayRow { key: row.component.clone(), members: vec![row], references: row.reference.clone(), quantity: "1".into() })
            .collect();
    }
    let mut groups: Vec<Vec<&'a ComponentRow>> = Vec::new();
    let mut index: BTreeMap<GroupKey, usize> = BTreeMap::new();
    for &row in filtered {
        let key = group_key(row);
        if let Some(&slot) = index.get(&key) {
            groups[slot].push(row);
        } else {
            let slot = groups.len();
            index.insert(key, slot);
            groups.push(vec![row]);
        }
    }
    groups
        .into_iter()
        .map(|mut members| {
            members.sort_by(|a, b| pcbcraft_engine::authoring::natural_cmp(&a.reference, &b.reference));
            let references = members.iter().map(|m| m.reference.as_str()).collect::<Vec<_>>().join(", ");
            let quantity = members.len().to_string();
            let key = format!("group:{}", members[0].component);
            DisplayRow { key, members, references, quantity }
        })
        .collect()
}

/// Parse clipboard text into a bounded 2D grid of cell strings (TSV / multi-line spreadsheet
/// range, with RFC-4180 quote unescaping for quoted cells). Rejects oversized payloads cleanly.
pub(crate) fn parse_spreadsheet_range(raw: &str) -> Result<Vec<Vec<String>>, String> {
    if raw.len() > MAX_PASTE_BYTES {
        return Err(format!("Pasted range exceeds the {} KiB limit.", MAX_PASTE_BYTES / 1024));
    }
    let trimmed = raw.strip_suffix("\r\n").or_else(|| raw.strip_suffix('\n')).unwrap_or(raw);
    if trimmed.is_empty() {
        return Err("Clipboard is empty.".into());
    }
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut chars = trimmed.chars().peekable();
    let mut in_quotes = false;
    let mut cell_start = true;
    let mut total_cells = 0usize;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cell.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cell.push(ch);
            }
            continue;
        }
        match ch {
            '"' if cell_start => {
                in_quotes = true;
                cell_start = false;
            }
            '\t' => {
                current_row.push(std::mem::take(&mut cell));
                total_cells += 1;
                if current_row.len() >= MAX_PASTE_COLS {
                    return Err(format!("Pasted range exceeds the {MAX_PASTE_COLS}-column limit."));
                }
                if total_cells > MAX_PASTE_CELLS {
                    return Err(format!("Pasted range exceeds the {MAX_PASTE_CELLS}-cell limit."));
                }
                cell_start = true;
            }
            '\r' | '\n' => {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                current_row.push(std::mem::take(&mut cell));
                total_cells += 1;
                if total_cells > MAX_PASTE_CELLS {
                    return Err(format!("Pasted range exceeds the {MAX_PASTE_CELLS}-cell limit."));
                }
                rows.push(std::mem::take(&mut current_row));
                if rows.len() >= MAX_PASTE_ROWS {
                    return Err(format!("Pasted range exceeds the {MAX_PASTE_ROWS}-row limit."));
                }
                cell_start = true;
            }
            other => {
                cell.push(other);
                cell_start = false;
            }
        }
    }
    if in_quotes {
        return Err("Pasted range has an unterminated quoted cell.".into());
    }
    current_row.push(cell);
    total_cells += 1;
    if current_row.len() > MAX_PASTE_COLS {
        return Err(format!("Pasted range exceeds the {MAX_PASTE_COLS}-column limit."));
    }
    if total_cells > MAX_PASTE_CELLS {
        return Err(format!("Pasted range exceeds the {MAX_PASTE_CELLS}-cell limit."));
    }
    rows.push(current_row);
    if rows.len() > MAX_PASTE_ROWS {
        return Err(format!("Pasted range exceeds the {MAX_PASTE_ROWS}-row limit."));
    }
    Ok(rows)
}

/// Table state owned by the open dialog. Filter, sort, grouping, selection and staged cell edits
/// stay purely in presentation state and never touch the project until Apply runs `part.set_fields`.
#[derive(Debug)]
pub(super) struct Table {
    source: ViewId,
    spreadsheet: bool,
    find: String,
    replacement: String,
    last_cell: Option<egui::Id>,
    draft: Option<Draft>,
    filter: String,
    filter_mode: FilterMode,
    grouped: bool,
    sort: ColumnSort,
    selected: BTreeSet<String>,
    anchor: Option<String>,
    /// Active cell cursor `(row_key, col_key)` for keyboard navigation, inline edit and range paste.
    active_cell: Option<(String, String)>,
    /// Currently open inline cell editor, if any.
    editing: Option<InlineEdit>,
    /// Scroll the active/edited row into view on this frame.
    reveal_active: bool,
    /// Pending inline/pasted cell edits keyed by `(component_id, col_key)`.
    pending: BTreeMap<(String, String), PendingValue>,
    /// Actual widget IDs of non-cell text inputs, used to avoid intercepting their Paste/keys.
    filter_widget_id: Option<egui::Id>,
    bulk_value_widget_id: Option<egui::Id>,
    /// Same-frame table keys deferred until after preceding typed text reaches the cell editor.
    deferred_events: Vec<Event>,
    field: String,
    value: String,
    footprint: String,
    preview: Option<Preview>,
    error: Option<String>,
    notice: Option<String>,
}

impl Default for Table {
    fn default() -> Self {
        Self::new(ViewId(0))
    }
}

impl Table {
    fn new(source: ViewId) -> Self {
        Self {
            source,
            spreadsheet: false,
            find: String::new(),
            replacement: String::new(),
            last_cell: None,
            draft: None,
            filter: String::new(),
            filter_mode: FilterMode::Text,
            grouped: false,
            sort: ColumnSort::default(),
            selected: BTreeSet::new(),
            anchor: None,
            active_cell: None,
            editing: None,
            reveal_active: false,
            pending: BTreeMap::new(),
            filter_widget_id: None,
            bulk_value_widget_id: None,
            deferred_events: Vec::new(),
            field: String::new(),
            value: String::new(),
            footprint: String::new(),
            preview: None,
            error: None,
            notice: None,
        }
    }

    /// The inputs a grouped-selection bulk preview of `targets` is made from now.
    fn bulk_inputs(&self, targets: &[&ComponentRow]) -> PreviewInputs {
        PreviewInputs::Bulk {
            anchor: self.anchor.clone(),
            filter: self.filter.clone(),
            find: self.find.clone(),
            replacement: self.replacement.clone(),
            targets: targets.iter().map(|row| row.component.clone()).collect(),
            field: self.field.clone(),
            value: self.value.clone(),
            footprint: self.footprint.clone(),
        }
    }

    /// The inputs a staged cell-edits preview is made from now.
    fn cell_inputs(&self, visible_components: &[&ComponentRow]) -> PreviewInputs {
        let mut visible_components: Vec<_> = visible_components.iter().map(|r| r.component.clone()).collect();
        visible_components.sort_unstable();
        PreviewInputs::Cells { pending: self.pending.clone(), visible_components }
    }

    /// Budget the full physical range plus untouched drafts before cloning any member values.
    /// A replacement consumes its slot only once, even at the limit.
    fn stage_cells(&mut self, cells: &[(&DisplayRow<'_>, &Column, PendingValue)]) -> Result<(), String> {
        let mut remaining_cells = MAX_PASTE_CELLS;
        let mut remaining_bytes = MAX_PASTE_BYTES;
        let mut reserve = |count: usize, value: &PendingValue| -> Result<(), String> {
            remaining_cells = remaining_cells.checked_sub(count).ok_or_else(|| format!("Expanded edits exceed the {MAX_PASTE_CELLS}-cell limit."))?;
            remaining_bytes = value
                .bytes()
                .checked_mul(count)
                .and_then(|size| remaining_bytes.checked_sub(size))
                .ok_or_else(|| format!("Expanded edits exceed the {} KiB limit.", MAX_PASTE_BYTES / 1024))?;
            Ok(())
        };
        let mut replaced = BTreeSet::new();
        for (row, column, value) in cells {
            reserve(row.members.len(), value)?;
            let key = column.key();
            for member in &row.members {
                replaced.insert((member.component.clone(), key.clone()));
            }
        }
        for (key, value) in &self.pending {
            if !replaced.contains(key) {
                reserve(1, value)?;
            }
        }
        for (row, column, value) in cells {
            let col_key = column.key();
            for member in &row.members {
                let matches_base = match value {
                    PendingValue::Text(text) => column.edit_text(text) == column.cell(member),
                    PendingValue::Footprint { key, .. } => {
                        member.footprint.as_ref().is_some_and(|fp| footprint_key(&fp.library, &fp.definition, fp.definition_revision) == *key)
                    }
                };
                let entry_key = (member.component.clone(), col_key.clone());
                if matches_base {
                    self.pending.remove(&entry_key);
                } else {
                    self.pending.insert(entry_key, value.clone());
                }
            }
        }
        Ok(())
    }

    /// Retire the editor only after the complete group fits. On refusal the caller must not
    /// change the selection, regroup the rows or continue to Preview or Apply.
    #[must_use]
    fn stage_cell(&mut self, row: &DisplayRow<'_>, column: &Column, value: PendingValue) -> bool {
        self.preview = None;
        self.notice = None;
        if let Err(error) = self.stage_cells(&[(row, column, value)]) {
            self.error = Some(error);
            if let Some(edit) = &mut self.editing {
                edit.just_opened = true;
                self.reveal_active = true;
            }
            return false;
        }
        self.error = None;
        self.editing = None;
        true
    }

    /// Commit the open text draft, or keep it for correction when staging fails.
    /// Leaving a mixed grouped cell untouched preserves its existing per-member staged edits.
    #[must_use]
    fn commit_inline_edit(&mut self, displayed: &[DisplayRow<'_>], cols: &[Column]) -> bool {
        let Some(edit) = &self.editing else { return true };
        if edit.draft == edit.initial_draft && !(edit.mixed && edit.touched) {
            self.editing = None;
            return true;
        }
        if let Some(row) = displayed.iter().find(|r| r.key == edit.row_key)
            && let Some(col) = cols.iter().find(|c| c.key() == edit.col_key)
            && *col != Column::Footprint
            && col.is_editable(row.is_multi())
        {
            return self.stage_cell(row, col, PendingValue::Text(edit.draft.clone()));
        }
        self.preview = None;
        self.error = Some("The edited cell is no longer available. Press Escape to cancel the draft.".into());
        false
    }

    /// Consume inline navigation keys even when the requested move fails. In that case the
    /// editor keeps the rejected draft instead of opening the destination and clearing the error.
    fn inline_keys(&mut self, input: &mut egui::InputState, displayed: &[DisplayRow<'_>], cols: &[Column]) {
        let Some(active) = &self.editing else { return };
        let (dr, dc) = if input.consume_key(Modifiers::NONE, Key::Escape) {
            self.editing = None;
            self.error = None;
            return;
        } else if input.consume_key(Modifiers::SHIFT, Key::Tab) {
            (0, -1)
        } else if input.consume_key(Modifiers::NONE, Key::Tab) {
            (0, 1)
        } else if input.consume_key(Modifiers::NONE, Key::Enter) {
            (1, 0)
        } else {
            return;
        };
        let pos = displayed.iter().position(|r| r.key == active.row_key).zip(cols.iter().position(|c| c.key() == active.col_key));
        if self.commit_inline_edit(displayed, cols)
            && let Some((r, c)) = pos
            && let Some((nr, nc)) = step_editable_cell(displayed, cols, r, c, dr, dc)
        {
            self.selected = BTreeSet::from([displayed[nr].key.clone()]);
            self.anchor = Some(displayed[nr].key.clone());
            self.begin_inline_edit(displayed, cols, nr, nc);
        }
    }

    /// Open the inline editor on `(row_index, col_index)` when that cell is editable.
    fn begin_inline_edit(&mut self, displayed: &[DisplayRow<'_>], cols: &[Column], row_index: usize, col_index: usize) {
        let Some(row) = displayed.get(row_index) else { return };
        let Some(col) = cols.get(col_index) else { return };
        if !col.is_editable(row.is_multi()) {
            return;
        }
        let cell = row.cell_display(col, &self.pending);
        let initial = if cell.mixed { String::new() } else { cell.text };
        self.active_cell = Some((row.key.clone(), col.key()));
        self.editing = Some(InlineEdit {
            row_key: row.key.clone(),
            col_key: col.key(),
            draft: initial.clone(),
            initial_draft: initial,
            mixed: cell.mixed,
            touched: false,
            just_opened: true,
        });
        self.reveal_active = true;
        self.error = None;
    }

    /// Build `part.set_fields` rows from all pending cell edits whose component is currently visible.
    fn pending_edits(&self, project: &Project, visible: &[&ComponentRow], data_cols: &[Column]) -> Result<Vec<Value>, String> {
        let visible_by_id: BTreeMap<&str, &ComponentRow> = visible.iter().map(|&r| (r.component.as_str(), r)).collect();
        let col_by_key: BTreeMap<String, &Column> = data_cols.iter().map(|c| (c.key(), c)).collect();
        let catalog = project.footprint_catalog();

        let mut per_component: BTreeMap<&str, Vec<(&Column, &PendingValue)>> = BTreeMap::new();
        for ((comp_id, col_key), val) in &self.pending {
            if visible_by_id.contains_key(comp_id.as_str())
                && let Some(&col) = col_by_key.get(col_key)
            {
                per_component.entry(comp_id.as_str()).or_default().push((col, val));
            }
        }
        if per_component.is_empty() {
            return Err("No pending cell edits on shown components.".into());
        }
        if per_component.len() > MAX_PASTE_ROWS {
            return Err(format!("At most {MAX_PASTE_ROWS} components can be edited in one batch."));
        }

        // Preserve visible row order for deterministic previews.
        let mut edits = Vec::with_capacity(per_component.len());
        for &row in visible {
            let Some(cell_edits) = per_component.remove(row.component.as_str()) else { continue };
            let mut edit = Map::new();
            edit.insert("component".into(), json!(row.component));
            let mut field_map = Map::new();
            for (column, pending_value) in cell_edits {
                match (column, pending_value) {
                    (Column::Reference, PendingValue::Text(v)) => {
                        edit.insert("reference".into(), json!(v.trim()));
                    }
                    (Column::Value, PendingValue::Text(v)) => {
                        edit.insert("value".into(), json!(v.trim()));
                    }
                    (Column::Footprint, PendingValue::Footprint { key, .. }) => {
                        let def = catalog
                            .iter()
                            .find(|d| footprint_key(&d.library, &d.id, d.revision) == *key)
                            .ok_or_else(|| format!("{}: chosen footprint is no longer in the catalog.", row.reference))?;
                        edit.insert("footprint".into(), footprint_edit_value(project, row, def));
                    }
                    (Column::Standard(id), PendingValue::Text(v)) => {
                        let value = v.as_str();
                        let name = row
                            .fields
                            .get(*id)
                            .map_or_else(|| STANDARD.iter().find(|(key, _)| key == id).map_or(*id, |(_, n)| *n).to_owned(), |f| f.name.clone());
                        field_map.insert((*id).to_owned(), if value.is_empty() { Value::Null } else { json!({"name": name, "value": value}) });
                    }
                    (Column::Named(name), PendingValue::Text(v)) => {
                        let value = v.as_str();
                        match named(row, name) {
                            Some((id, field)) => {
                                let entry = if value.is_empty() { Value::Null } else { json!({"name": field.name, "value": value}) };
                                field_map.insert(id.clone(), entry);
                            }
                            None if !value.is_empty() => {
                                let id = fields::new_id()?;
                                field_map.insert(id, json!({"name": name, "value": value}));
                            }
                            None => {}
                        }
                    }
                    _ => {}
                }
            }
            if !field_map.is_empty() {
                edit.insert("fields".into(), Value::Object(field_map));
            }
            edits.push(Value::Object(edit));
        }
        Ok(edits)
    }

    #[cfg(test)]
    pub(super) fn clear_error(&mut self) {
        self.error = None;
    }

    /// Render the same change list and confirmation controls for both editing modes.
    fn review_controls(&self, ui: &mut egui::Ui) -> (bool, bool) {
        let (mut apply, mut cancel) = (false, false);
        if let Some(review) = &self.preview {
            if review.changes.is_empty() {
                ui.label("The selected components already have this value.");
            } else {
                let changes: Vec<TableEntry> = review
                    .changes
                    .iter()
                    .enumerate()
                    .map(|(index, change)| TableEntry {
                        key: index.to_string(),
                        cells: vec![
                            change["reference"].as_str().unwrap_or_default().to_owned(),
                            change_field(change),
                            change_text(&change["old"]),
                            change_text(&change["new"]),
                        ],
                        selected: false,
                        branch: None,
                        nested: false,
                    })
                    .collect();
                ui.label(format!("{} field changes on {} components", changes.len(), review.edits.as_array().map_or(0, Vec::len)));
                ui.allocate_ui(egui::vec2(ui.available_width(), 180.), |ui| {
                    tables::table(ui, &["Component", "Field", "Old", "New"], &changes, |_| {})
                });
            }
            ui.horizontal(|ui| {
                apply = controls::enabled_button(ui, !review.changes.is_empty(), "Apply").clicked();
                cancel = controls::button(ui, "Cancel").clicked();
            });
        }
        (apply, cancel)
    }
    fn replacement_toolbar(&mut self, ui: &mut egui::Ui, shown: usize) -> bool {
        let mut preview = false;
        controls::named_collapsing_unindented(
            ui,
            "component_table_replace",
            &format!("Find and Replace · All shown rows ({shown}), regardless of selection"),
            true,
            None,
            crate::dialog_target!("component_table", "toggle_replace").into(),
            |ui| {
                let height = pcbcraft_chrome::Tokens::get().control_height;
                ui.spacing_mut().interact_size.y = height;
                ui.horizontal_wrapped(|ui| {
                    for (label, text, handle) in [
                        ("Find", &mut self.find, crate::dialog_target!("component_table", "find")),
                        ("Replace with", &mut self.replacement, crate::dialog_target!("component_table", "replace")),
                    ] {
                        let label = ui.label(label);
                        ui.allocate_ui_with_layout(egui::vec2(200., height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let response = controls::text(ui, text).labelled_by(label.id);
                            automation::publish(ui, &response, handle);
                        });
                    }
                    preview = controls::enabled_button(ui, !self.find.is_empty() && shown > 0, "Preview replacements in shown rows").clicked();
                });
            },
        );
        preview
    }

    fn anchor_row<'a>(&self, targets: &[&'a ComponentRow]) -> Option<&'a ComponentRow> {
        targets.iter().copied().find(|row| self.anchor.as_ref() == Some(&row.component))
    }

    fn proposals<'a>(
        &self,
        operation: &Operation,
        column: &Column,
        shown: &[&'a ComponentRow],
        targets: &[&'a ComponentRow],
    ) -> Vec<(&'a ComponentRow, String)> {
        match operation {
            Operation::Set(_) => targets.iter().map(|&row| (row, self.value.clone())).collect(),
            Operation::Inline(draft) => {
                shown.iter().copied().find(|row| row.component == draft.component).map(|row| (row, draft.value.clone())).into_iter().collect()
            }
            Operation::Fill => {
                let Some(anchor) = self.anchor_row(targets) else { return Vec::new() };
                let value = column.cell(anchor);
                targets.iter().copied().filter(|row| column.cell(row) != value).map(|row| (row, value.to_owned())).collect()
            }
            Operation::Replace => shown
                .iter()
                .copied()
                .filter_map(|row| {
                    let old = column.cell(row);
                    if !old.contains(&self.find) {
                        return None;
                    }
                    let new = old.replace(&self.find, &self.replacement);
                    (column.edit_text(&new) != old).then_some((row, new))
                })
                .collect(),
        }
    }

    /// Build one `part.set_fields` row per target that sets the chosen column to the typed value.
    fn edits(&self, project: &Project, rows: &[(&ComponentRow, String)], column: &Column) -> Result<Vec<Value>, String> {
        let footprint = match column {
            Column::Footprint => Some(
                project
                    .footprint_catalog()
                    .into_iter()
                    .find(|d| footprint_key(&d.library, &d.id, d.revision) == self.footprint)
                    .ok_or("Choose a footprint to assign.")?,
            ),
            _ => None,
        };
        rows.iter()
            .map(|(row, text)| {
                let value = column.edit_text(text);
                let mut edit = json!({"component": row.component});
                match column {
                    Column::Reference => edit["reference"] = json!(value),
                    Column::Quantity => return Err("Qty is derived from grouped components and cannot be edited.".into()),
                    Column::Value => edit["value"] = json!(value),
                    Column::Footprint => {
                        let definition = footprint.as_ref().ok_or("Choose a footprint to assign.")?;
                        edit["footprint"] = footprint_edit_value(project, row, definition);
                    }
                    Column::Standard(id) => {
                        let name = row
                            .fields
                            .get(*id)
                            .map_or_else(|| STANDARD.iter().find(|(key, _)| key == id).map_or(*id, |(_, n)| *n).to_owned(), |f| f.name.clone());
                        let id = (*id).to_owned();
                        edit["fields"] = json!({id: (!value.is_empty()).then(|| json!({"name": name, "value": value}))});
                    }
                    Column::Named(name) => match named(row, name) {
                        Some((id, field)) => edit["fields"] = json!({id: (!value.is_empty()).then(|| json!({"name": field.name, "value": value}))}),
                        None if !value.is_empty() => {
                            let id = fields::new_id()?;
                            edit["fields"] = json!({id: {"name": name, "value": value}});
                        }
                        None => {}
                    },
                }
                Ok(edit)
            })
            .collect()
    }

    /// Stage a parsed spreadsheet grid starting at `(start_row, start_col)`. Validates all bounds,
    /// read-only targets and footprint lookups up front before mutating any staged cells.
    fn apply_paste_grid(
        &mut self,
        project: &Project,
        displayed: &[DisplayRow<'_>],
        cols: &[Column],
        start_row: usize,
        start_col: usize,
        grid: &[Vec<String>],
    ) -> Result<usize, String> {
        let max_cols = grid.iter().map(Vec::len).max().unwrap_or(0);
        if max_cols == 0 || grid.is_empty() {
            return Err("Clipboard has no cells to paste.".into());
        }
        if start_row + grid.len() > displayed.len() {
            return Err(format!("Pasted range ({} rows) does not fit from row {} ({} shown rows).", grid.len(), start_row + 1, displayed.len()));
        }
        if start_col + max_cols > cols.len() {
            return Err(format!(
                "Pasted range ({} columns) does not fit from column {} ({} columns).",
                max_cols,
                cols[start_col].label(),
                cols.len()
            ));
        }
        let catalog = project.footprint_catalog();
        let mut staged = Vec::new();
        for (r_off, row_cells) in grid.iter().enumerate() {
            let row = &displayed[start_row + r_off];
            for (c_off, raw_cell) in row_cells.iter().enumerate() {
                let col = &cols[start_col + c_off];
                if !col.is_editable(row.is_multi()) {
                    return Err(match col {
                        Column::Quantity => "Cannot paste into the read-only Qty column.".into(),
                        Column::Reference => format!(
                            "Cannot set one Reference on grouped row {} ({} components); ungroup to edit references.",
                            row.references,
                            row.members.len()
                        ),
                        _ => format!("Column {} is read-only.", col.label()),
                    });
                }
                let value = match col {
                    Column::Footprint => {
                        let needle = raw_cell.trim();
                        if needle.is_empty() {
                            return Err(format!("Row {}: footprint cell cannot be cleared by paste; choose a footprint.", row.references));
                        }
                        let found = resolve_footprint_paste(&catalog, needle, &row.references)?;
                        PendingValue::Footprint { key: footprint_key(&found.library, &found.id, found.revision), label: found.name.clone() }
                    }
                    _ => PendingValue::Text(raw_cell.clone()),
                };
                staged.push((row, col, value));
            }
        }
        self.stage_cells(&staged)?;
        Ok(staged.len())
    }
}

/// Resolve a pasted footprint cell against the project's pinned catalog.
/// Prefers an exact immutable `library/id/revision` key; otherwise requires a unique match across
/// `library/id`, `id`, or `name` and rejects ambiguous aliases with a qualification hint.
fn resolve_footprint_paste<'a>(
    catalog: &'a [std::sync::Arc<pcbcraft_engine::board::definition::FootprintDefinition>],
    needle: &str,
    row_label: &str,
) -> Result<&'a pcbcraft_engine::board::definition::FootprintDefinition, String> {
    if let Some(exact) = catalog.iter().find(|d| footprint_key(&d.library, &d.id, d.revision) == needle) {
        return Ok(exact);
    }
    let matches: Vec<_> = catalog
        .iter()
        .filter(|d| {
            d.name.eq_ignore_ascii_case(needle)
                || d.id.eq_ignore_ascii_case(needle)
                || format!("{}/{}", d.library, d.id).eq_ignore_ascii_case(needle)
                || footprint_key(&d.library, &d.id, d.revision).eq_ignore_ascii_case(needle)
        })
        .collect();
    match matches.as_slice() {
        [only] => Ok(*only),
        [] => Err(format!("Row {row_label}: unknown footprint `{needle}`.")),
        many => {
            let candidates = many.iter().map(|d| footprint_key(&d.library, &d.id, d.revision)).collect::<Vec<_>>().join(", ");
            Err(format!("Row {row_label}: ambiguous footprint `{needle}` matches {candidates}; specify library/id/revision."))
        }
    }
}

/// Build the `part.set_fields` footprint payload for one component and catalog definition,
/// preserving saved pin mappings and unconnected pads when keeping the same package.
fn footprint_edit_value(project: &Project, row: &ComponentRow, definition: &pcbcraft_engine::board::definition::FootprintDefinition) -> Value {
    let (mapping, unconnected) = project.default_footprint_choice(&row.component, definition).unwrap_or_else(|| {
        let numbers = project
            .components()
            .find(|part| part.id() == row.component)
            .map(|part| part.definition.pins().iter().map(|pin| (pin.number.clone(), PadIds::from(pin.number.as_str()))).collect())
            .unwrap_or_default();
        (numbers, Vec::new())
    });
    json!({
        "library": definition.library,
        "definition": definition.id,
        "definition_revision": definition.revision,
        "mapping": mapping,
        "unconnected_pads": unconnected,
    })
}

/// Each word must occur in a displayed value. Absent columns cannot match a nonempty word,
/// so search the component's own fields rather than the project-wide union of column names.
fn matches_text(row: &ComponentRow, filter: &str) -> bool {
    filter.split_whitespace().all(|word| {
        let word = word.to_lowercase();
        [row.reference.as_str(), row.value.as_str(), Column::Footprint.cell(row)]
            .into_iter()
            .chain(row.fields.values().map(|field| field.value.as_str()))
            .any(|value| value.to_lowercase().contains(&word))
    })
}

/// A footprint choice's key in the edit dropdown.
fn footprint_key(library: &str, id: &str, revision: u32) -> String {
    format!("{library}/{id}/{revision}")
}

/// Readable text of one changed field for the preview: a field's value, a package's name or
/// address, or "(none)" when absent.
fn change_text(value: &Value) -> String {
    match value {
        Value::Null => "(none)".into(),
        Value::String(text) => text.clone(),
        Value::Object(object) if object.contains_key("definition") => format!(
            "{} / {} r{}",
            object.get("library").and_then(Value::as_str).unwrap_or_default(),
            object.get("definition").and_then(Value::as_str).unwrap_or_default(),
            object.get("definition_revision").map(Value::to_string).unwrap_or_default()
        ),
        Value::Object(object) => object.get("value").and_then(Value::as_str).unwrap_or_default().to_owned(),
        other => other.to_string(),
    }
}

/// The preview's name for a changed field: its own name when it carries one, marked as a
/// column header is for a custom field named like a standard one.
fn change_field(change: &Value) -> String {
    let field = change["field"].as_str().unwrap_or_default();
    let named = [&change["new"], &change["old"]].into_iter().find_map(|value| value.get("name").and_then(Value::as_str));
    match (field, named) {
        ("reference", _) => "Reference".into(),
        ("value", _) => "Value".into(),
        ("footprint", _) => "Footprint".into(),
        (id, Some(name)) if !STANDARD.iter().any(|(key, _)| *key == id) => custom_label(name),
        (_, Some(name)) => name.into(),
        (id, None) => id.into(),
    }
}

/// Apply a row click to the shown rows' `keys`: plain selects one row, Ctrl/Command toggles it,
/// and Shift selects the shown rows between the last clicked row and this one.
pub(super) fn click(selected: &mut BTreeSet<String>, anchor: &mut Option<String>, keys: &[&str], index: usize, modifiers: egui::Modifiers) {
    let Some(key) = keys.get(index).map(|key| (*key).to_owned()) else { return };
    let from = anchor.as_ref().and_then(|anchor| keys.iter().position(|key| key == anchor));
    if let (true, Some(from)) = (modifiers.shift, from) {
        *selected = keys[from.min(index)..=from.max(index)].iter().map(|key| (*key).to_owned()).collect();
        return;
    }
    if modifiers.command {
        if !selected.remove(&key) {
            selected.insert(key.clone());
        }
    } else {
        *selected = BTreeSet::from([key.clone()]);
    }
    *anchor = Some(key);
}

/// Name the component a refusal starts with by its reference; the engine names it by its id.
fn refusal(error: &str, rows: &[ComponentRow]) -> String {
    let named =
        error.split_once(": ").and_then(|(id, rest)| rows.iter().find(|row| row.component == id).map(|row| format!("{}: {rest}", row.reference)));
    named.unwrap_or_else(|| error.to_owned())
}

/// Locate the first placed schematic unit of `component_id` across all sheets for Reveal.
fn locate_component(project: &Project, component_id: &str) -> Option<navigation::Destination> {
    for sheet in project.sheets() {
        let Some(projected) = project.for_sheet(sheet.target) else { continue };
        if let Some(symbol) = projected.symbols().iter().find(|s| s.component_id() == component_id) {
            return navigation::locate_object(project, sheet.target, &navigation::Target::Symbol(symbol.id()));
        }
    }
    None
}

/// Move to the next/previous editable cell in `displayed` × `cols` when Tab / Shift+Tab / Enter
/// is pressed during inline editing.
fn step_editable_cell(
    displayed: &[DisplayRow<'_>],
    cols: &[Column],
    row_index: usize,
    col_index: usize,
    row_delta: isize,
    col_delta: isize,
) -> Option<(usize, usize)> {
    if displayed.is_empty() || cols.is_empty() {
        return None;
    }
    if row_delta != 0 {
        let next_row = row_index as isize + row_delta;
        if !(0..displayed.len() as isize).contains(&next_row) {
            return None;
        }
        let r = next_row as usize;
        if cols[col_index].is_editable(displayed[r].is_multi()) {
            return Some((r, col_index));
        }
        return (0..cols.len()).find(|&c| cols[c].is_editable(displayed[r].is_multi())).map(|c| (r, c));
    }
    let total = displayed.len() * cols.len();
    let mut flat = row_index * cols.len() + col_index;
    for _ in 0..total {
        let next = flat as isize + col_delta;
        if !(0..total as isize).contains(&next) {
            return None;
        }
        flat = next as usize;
        let (r, c) = (flat / cols.len(), flat % cols.len());
        if cols[c].is_editable(displayed[r].is_multi()) {
            return Some((r, c));
        }
    }
    None
}

impl PcbApp {
    /// Open the table over the current project; nothing is captured until a preview.
    pub(super) fn open_component_table(&mut self) {
        if self.session.project().is_some() {
            let source = self.views.active.id();
            self.dialog = Dialog::ComponentTable(Box::new(Table::new(source)));
        }
    }

    /// Run a `part.set_fields` dry-run preview and store the result or refusal on `table`.
    fn run_component_table_preview(&mut self, table: &mut Table, edits: Vec<Value>, inputs: PreviewInputs) {
        table.preview = None;
        table.error = None;
        let revision = self.session.revision();
        let params = json!({"edits": edits, "dry_run": true, "expected_revision": revision});
        match self.execute_editor_command(SET_FIELDS, &params) {
            Ok(reply) => {
                let changes = reply["changes"].as_array().cloned().unwrap_or_default();
                table.preview = Some(Preview { edits: params["edits"].clone(), revision, changes, inputs });
            }
            Err(error) => table.error = Some(error.to_string()),
        }
    }

    /// Draw the table and its grouped edit. A preview is a dry run of the exact rows Apply sends;
    /// Apply carries the preview's revision, so an edit made elsewhere since is refused, and the
    /// engine's refusals show as they are. Rows the filter hides are never edited.
    pub(super) fn component_table_dialog(&mut self, ctx: &egui::Context, mut table: Box<Table>) {
        if table.spreadsheet {
            return self.component_spreadsheet(ctx, table);
        }
        let Some(project) = self.session.snapshot() else { return };
        let rows = project.component_rows();
        let columns = data_columns(&rows);
        let mut shown: Vec<&ComponentRow> = Vec::new();
        let mut targets: Vec<&ComponentRow> = Vec::new();
        let headers: Vec<String> = columns.iter().map(Column::label).collect();
        let header_refs: Vec<_> = headers.iter().map(|s| (s.as_str(), 1.)).collect();
        let keys: Vec<String> = columns.iter().map(Column::key).collect();
        if !keys.contains(&table.field) {
            table.field = Column::Value.key();
        }
        let mut preview = None;
        let (mut apply, mut cancel, mut close) = (false, false, false);
        let mut clicked = None;
        let mut begin = None;
        let mut editing = false;
        let revision = self.session.revision();
        if table.draft.is_some() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            table.draft = None;
        }
        let closing = shell::dialog_width(ctx, "component_table", "Component fields", 1040., |ui| {
            ui.horizontal_wrapped(|ui| {
                if controls::named_button(ui, table.draft.is_none(), "Spreadsheet", crate::dialog_target!("component_table", "spreadsheet"))
                    .on_hover_text("Group identical parts, filter by query or stage a range of cell edits")
                    .clicked()
                {
                    table.spreadsheet = true;
                    table.preview = None;
                    table.error = None;
                    ctx.request_repaint();
                }
                controls::search(ui, ui.make_persistent_id("component_table_filter"), &mut table.filter, "Filter components", "Filter components");
            });
            // Use the post-search filter for both the proposed edits and the preview's input snapshot.
            shown = rows.iter().filter(|row| matches_text(row, &table.filter)).collect();
            table.sort.apply(&mut shown, |row, column| columns.get(column).map_or("", |c| c.cell(row)));
            targets = shown.iter().copied().filter(|row| table.selected.contains(&row.component)).collect();
            if table.preview.as_ref().is_some_and(|review| review.inputs != table.bulk_inputs(&targets)) {
                table.preview = None;
            }
            let entries: Vec<TableEntry> = shown
                .iter()
                .map(|row| TableEntry {
                    key: row.component.clone(),
                    cells: columns.iter().map(|column| column.cell(row).to_owned()).collect(),
                    selected: table.selected.contains(&row.component),
                    branch: None,
                    nested: false,
                })
                .collect();
            ui.label(format!("{} components · {} shown · {} selected", rows.len(), shown.len(), targets.len()));
            let active_row = table.draft.as_ref().and_then(|draft| shown.iter().position(|row| row.component == draft.component));
            let can_fill = targets.len() > 1 && table.anchor_row(&targets).is_some();
            let menu = [
                tables::RowMenuItem { key: "fill", label: "Fill down", shortcut: "", separated: false, enabled: can_fill, danger: false },
                tables::RowMenuItem { key: "set", label: "Set value for selection", shortcut: "", separated: false, enabled: true, danger: false },
            ];
            let row_click = tables::sortable_table_with_cells(
                ui,
                "component_table",
                &header_refs,
                &mut table.sort,
                &entries,
                ("No matching components", 360., active_row),
                |ui, index, col| {
                    let row = shown[index];
                    let column = &columns[col];
                    if *column == Column::Footprint {
                        return false;
                    }
                    let handle = format!("component_table/{}/{}", row.component, keys[col]);
                    if let Some(draft) = &mut table.draft
                        && draft.component == row.component
                        && draft.column == *column
                    {
                        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let response = tables::cell_field(ui, &mut draft.value, std::mem::take(&mut draft.opening), &handle);
                        // Widget focus survives switching applications, unlike Response::has_focus.
                        editing = ctx.memory(|memory| memory.has_focus(response.id));
                        if (editing || response.lost_focus()) && enter {
                            preview = table.draft.take().map(|draft| {
                                if draft.selection {
                                    table.value = draft.value;
                                    table.field = draft.column.key();
                                    Operation::Set(draft.revision)
                                } else {
                                    Operation::Inline(draft)
                                }
                            });
                        }
                        return true;
                    }
                    let response = ui.interact(ui.max_rect(), ui.make_persistent_id((&handle, "select")), egui::Sense::click());
                    let action = if entries[index].selected {
                        tables::row_context_menu(ui, &response, "component_table", &format!("{}/{}", row.component, keys[col]), &menu)
                    } else {
                        None
                    };
                    automation::publish(ui, &response, handle);
                    let enter = response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    // egui counts rapid clicks even when they land on different cells. A fast
                    // Shift/Ctrl selection must not start an editor on the second row.
                    let modifiers = ui.input(|i| i.modifiers);
                    let double = response.double_clicked() && table.last_cell == Some(response.id) && !modifiers.shift && !modifiers.command;
                    if action.is_some() {
                        table.field.clone_from(&keys[col]);
                    }
                    if action == Some(0) {
                        preview = Some(Operation::Fill);
                    } else if action == Some(1) || double || enter {
                        begin = Some(Draft {
                            component: row.component.clone(),
                            column: column.clone(),
                            value: column.cell(row).to_owned(),
                            revision,
                            opening: true,
                            selection: action == Some(1),
                        });
                    } else if response.clicked() {
                        response.request_focus();
                        table.last_cell = Some(response.id);
                        clicked = Some((index, modifiers));
                        if !modifiers.shift && *column != Column::Reference {
                            table.field.clone_from(&keys[col]);
                        }
                    }
                    false
                },
            );
            if let Some(index) = row_click
                && clicked.is_none()
                && begin.is_none()
                && !editing
            {
                clicked = Some((index, ui.input(|i| i.modifiers)));
            }
            if table.draft.as_ref().is_some_and(|draft| draft.selection) {
                ui.label(format!("Enter to preview changes to {} selected rows · Escape to cancel", targets.len()));
            }
            let options: Vec<(&str, String)> = keys.iter().zip(&headers).map(|(key, label)| (key.as_str(), label.clone())).collect();
            properties::choice(ui, "Field", "component_table_field", &mut table.field, &options);
            if table.field == Column::Footprint.key() {
                let catalog = project.footprint_catalog();
                let keys: Vec<String> = catalog.iter().map(|d| footprint_key(&d.library, &d.id, d.revision)).collect();
                let footprints: Vec<(&str, String)> = catalog
                    .iter()
                    .zip(&keys)
                    .map(|(d, key)| (key.as_str(), format!("{} · {} / {} r{}", d.name, d.library, d.id, d.revision)))
                    .collect();
                properties::choice(ui, "Footprint", "component_table_footprint", &mut table.footprint, &footprints);
            } else {
                ui.horizontal(|ui| {
                    let label = ui.label("New value");
                    controls::text(ui, &mut table.value).labelled_by(label.id);
                });
            }
            ui.horizontal(|ui| {
                if controls::enabled_button(ui, !targets.is_empty(), format!("Preview change to {} selected", targets.len())).clicked() {
                    preview = Some(Operation::Set(revision));
                }
                if table.field != Column::Footprint.key() {
                    let anchor = table.anchor_row(&targets);
                    if controls::enabled_button(ui, can_fill, "Preview fill-down").clicked() {
                        preview = Some(Operation::Fill);
                    }
                    if let Some(row) = anchor {
                        ui.label(format!("From {} in the chosen field", row.reference));
                    }
                }
            });
            if table.field != Column::Footprint.key() && table.replacement_toolbar(ui, shown.len()) {
                preview = Some(Operation::Replace);
            }
            if let Some(error) = &table.error {
                ui.label(shell::error(refusal(error, &rows)));
            }
            (apply, cancel) = table.review_controls(ui);
            close = controls::named_button(ui, true, "Close", crate::dialog_target!("component_table", "close")).clicked();
        });
        if !editing {
            table.draft = None;
        }
        if let Some(draft) = begin {
            table.draft = Some(draft);
            table.error = None;
            table.preview = None;
            ctx.request_repaint();
        }
        if cancel || clicked.is_some() || table.preview.as_ref().is_some_and(|review| review.inputs != table.bulk_inputs(&targets)) {
            table.preview = None;
        }
        if let Some((index, modifiers)) = clicked {
            let keys: Vec<&str> = shown.iter().map(|row| row.component.as_str()).collect();
            click(&mut table.selected, &mut table.anchor, &keys, index, modifiers);
        }
        if let Some(operation) = preview {
            table.preview = None;
            table.error = None;
            let (column, revision) = match &operation {
                Operation::Inline(draft) => (&draft.column, draft.revision),
                _ => {
                    let revision = if let Operation::Set(start) = &operation { *start } else { revision };
                    (columns.iter().find(|column| column.key() == table.field).unwrap_or(&Column::Value), revision)
                }
            };
            let proposals = table.proposals(&operation, column, &shown, &targets);
            match table.edits(&project, &proposals, column) {
                Ok(edits) if edits.is_empty() => table.error = Some("No matching changes.".into()),
                Ok(edits) => {
                    let params = json!({"edits": edits, "dry_run": true, "expected_revision": revision});
                    match self.execute_editor_command(SET_FIELDS, &params) {
                        Ok(reply) => {
                            let changes = reply["changes"].as_array().cloned().unwrap_or_default();
                            apply = matches!(operation, Operation::Inline(_));
                            if !apply || !changes.is_empty() {
                                table.preview =
                                    Some(Preview { edits: params["edits"].clone(), revision, changes, inputs: table.bulk_inputs(&targets) });
                            }
                        }
                        Err(error) => {
                            table.error = Some(error.to_string());
                            if let Operation::Inline(mut draft) = operation {
                                // Enter surrendered focus. Reopen the same draft without rebasing its revision.
                                draft.opening = true;
                                table.draft = Some(draft);
                                ctx.request_repaint();
                            }
                        }
                    }
                }
                Err(error) => table.error = Some(error),
            }
        }
        if apply && let Some(review) = table.preview.take() {
            self.run(SET_FIELDS, &json!({"edits": review.edits, "expected_revision": review.revision}));
            table.error = self.message.take();
        }
        if !close && !closing {
            self.dialog = Dialog::ComponentTable(table);
        }
    }

    /// Draw the component table with text or query filtering, toggleable grouped-component rows,
    /// direct per-cell inline editing, multi-cell spreadsheet range paste, and grouped selection
    /// edits. Every change previews via `part.set_fields` (`dry_run`) and applies as one undo step.
    fn component_spreadsheet(&mut self, ctx: &egui::Context, mut table: Box<Table>) {
        let Some(project) = self.session.snapshot() else { return };
        let rows = project.component_rows();
        let data_cols = data_columns(&rows);
        let cols = display_columns(&data_cols, table.grouped);

        // Filter physical components using plain text or `pcbcraft_engine::query` object queries.
        let mut query_error: Option<String> = None;
        let mut active_query_filter = false;
        let filtered: Vec<&ComponentRow> = if table.filter.trim().is_empty() {
            rows.iter().collect()
        } else {
            match table.filter_mode {
                FilterMode::Text => rows.iter().filter(|row| matches_text(row, &table.filter)).collect(),
                FilterMode::Query => match project.filter_component_rows(&rows, &table.filter) {
                    Ok(indices) => {
                        active_query_filter = true;
                        indices.into_iter().filter_map(|i| rows.get(i)).collect()
                    }
                    Err(ComponentFilterError::Parse(err)) => {
                        query_error = Some(format!("Query error ({err})"));
                        Vec::new()
                    }
                    Err(ComponentFilterError::Unavailable(err)) => {
                        query_error = Some(format!("Query unavailable ({err})"));
                        Vec::new()
                    }
                },
                FilterMode::Auto => match project.filter_component_rows(&rows, &table.filter) {
                    Ok(indices) => {
                        active_query_filter = true;
                        indices.into_iter().filter_map(|i| rows.get(i)).collect()
                    }
                    Err(ComponentFilterError::Parse(_)) => rows.iter().filter(|row| matches_text(row, &table.filter)).collect(),
                    Err(ComponentFilterError::Unavailable(err)) => {
                        query_error = Some(format!("Query unavailable ({err})"));
                        Vec::new()
                    }
                },
            }
        };

        let mut displayed = build_display_rows(&filtered, table.grouped);
        if let Some(sort_col) = table.sort.column()
            && sort_col < cols.len()
        {
            let col = &cols[sort_col];
            let pending = &table.pending;
            let mut keyed: Vec<(DisplayRow<'_>, String)> = displayed
                .into_iter()
                .map(|row| {
                    let key = row.cell_display(col, pending).text;
                    (row, key)
                })
                .collect();
            table.sort.apply(&mut keyed, |(_, key), _| key.as_str());
            displayed = keyed.into_iter().map(|(row, _)| row).collect();
        }

        // Physical components currently shown (used to scope both selection targets and pending edits).
        let visible_components: Vec<&ComponentRow> = displayed.iter().flat_map(|row| row.members.iter().copied()).collect();
        let targets: Vec<&ComponentRow> =
            displayed.iter().filter(|row| table.selected.contains(&row.key)).flat_map(|row| row.members.iter().copied()).collect();
        let selected_rows_count = displayed.iter().filter(|row| table.selected.contains(&row.key)).count();

        // Keyboard and multi-cell clipboard paste handling run before `shell::dialog_width` so
        // inline Escape/Tab/Enter stay inside the table instead of dismissing the dialog.
        let mut auto_preview_cells = false;
        let filter_or_bulk_focused =
            ctx.memory(|m| table.filter_widget_id.is_some_and(|id| m.has_focus(id)) || table.bulk_value_widget_id.is_some_and(|id| m.has_focus(id)));

        // Replay deferred table keys in event order; if typing precedes Enter/Tab in the same
        // frame while editing a cell, let the cell editor absorb the text first.
        let deferred = std::mem::take(&mut table.deferred_events);
        let inline_editing_now = table.editing.is_some();
        let held = ctx.input_mut(|input| {
            if !deferred.is_empty() {
                let mut events = deferred;
                events.append(&mut input.events);
                input.events = events;
            }
            if !inline_editing_now {
                return None;
            }
            let at = input.events.iter().position(|e| matches!(e, Event::Key { key: Key::Enter | Key::Tab, pressed: true, .. }))?;
            let has_prior_text = input.events[..at].iter().any(|e| matches!(e, Event::Text(_) | Event::Paste(_)));
            has_prior_text.then(|| input.events.split_off(at))
        });
        if let Some(held) = held {
            table.deferred_events = held;
            ctx.request_repaint();
        }

        // 1. Intercept multi-cell clipboard Paste (or any Paste when no non-cell text field is focused).
        if !filter_or_bulk_focused {
            let inline_editing = table.editing.is_some();
            let pasted = ctx.input_mut(|input| {
                let mut found = None;
                input.events.retain(|event| {
                    if let Event::Paste(text) = event {
                        let is_multi_cell = text.contains('\t') || text.contains('\n') || text.contains('\r');
                        if !inline_editing || is_multi_cell {
                            found = Some(text.clone());
                            return false;
                        }
                    }
                    true
                });
                found
            });
            if let Some(text) = pasted {
                table.preview = None;
                table.error = None;
                table.notice = None;
                match parse_spreadsheet_range(&text) {
                    Ok(grid) => {
                        if displayed.is_empty() {
                            table.error = Some("No matching components to paste into.".into());
                        } else {
                            let default_col = cols.iter().position(|c| *c == Column::Value).unwrap_or(0);
                            let target = match &table.active_cell {
                                Some((rk, ck)) => match (displayed.iter().position(|r| r.key == *rk), cols.iter().position(|c| c.key() == *ck)) {
                                    (Some(r), Some(c)) => Ok((r, c)),
                                    _ => Err("Selected cell is hidden by the current filter; select a visible cell before pasting.".to_owned()),
                                },
                                None => Ok((displayed.iter().position(|r| table.selected.contains(&r.key)).unwrap_or(0), default_col)),
                            };
                            match target
                                .and_then(|(start_row, start_col)| table.apply_paste_grid(&project, &displayed, &cols, start_row, start_col, &grid))
                            {
                                Ok(count) => {
                                    table.editing = None;
                                    table.notice = Some(format!(
                                        "Pasted {count} cell{} ({}×{}). Review the dry-run preview and Apply to commit.",
                                        if count == 1 { "" } else { "s" },
                                        grid.len(),
                                        grid.iter().map(Vec::len).max().unwrap_or(0)
                                    ));
                                    auto_preview_cells = true;
                                }
                                Err(err) => table.error = Some(err),
                            }
                        }
                    }
                    Err(err) => table.error = Some(err),
                }
            }
        }

        // 2. Keyboard navigation for active inline edit or active cell cursor.
        if table.editing.is_some() {
            ctx.input_mut(|input| table.inline_keys(input, &displayed, &cols));
        } else if !filter_or_bulk_focused
            && !ctx.egui_wants_keyboard_input()
            && let Some((rk, ck)) = table.active_cell.clone()
            && let Some(r) = displayed.iter().position(|row| row.key == rk)
            && let Some(c) = cols.iter().position(|col| col.key() == ck)
        {
            let (dr, dc, start_edit) = ctx.input_mut(|input| {
                if input.consume_key(Modifiers::NONE, Key::Enter) || input.consume_key(Modifiers::NONE, Key::F2) {
                    (0isize, 0isize, true)
                } else if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    (1, 0, false)
                } else if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    (-1, 0, false)
                } else if input.consume_key(Modifiers::NONE, Key::ArrowRight) || input.consume_key(Modifiers::NONE, Key::Tab) {
                    (0, 1, false)
                } else if input.consume_key(Modifiers::NONE, Key::ArrowLeft) || input.consume_key(Modifiers::SHIFT, Key::Tab) {
                    (0, -1, false)
                } else {
                    (0, 0, false)
                }
            });
            if start_edit {
                table.begin_inline_edit(&displayed, &cols, r, c);
            } else if dr != 0 || dc != 0 {
                let nr = (r as isize + dr).clamp(0, displayed.len().saturating_sub(1) as isize) as usize;
                let nc = (c as isize + dc).clamp(0, cols.len().saturating_sub(1) as isize) as usize;
                let next_key = displayed[nr].key.clone();
                table.active_cell = Some((next_key.clone(), cols[nc].key()));
                table.selected = BTreeSet::from([next_key.clone()]);
                table.anchor = Some(next_key);
                table.reveal_active = true;
            }
        }

        // Drop a stale preview whenever its underlying inputs change.
        if let Some(review) = &table.preview {
            let still_current = match &review.inputs {
                PreviewInputs::Bulk { .. } => review.inputs == table.bulk_inputs(&targets),
                PreviewInputs::Cells { .. } => review.inputs == table.cell_inputs(&visible_components),
            };
            if !still_current {
                table.preview = None;
            }
        }

        let headers: Vec<String> = cols.iter().map(Column::label).collect();
        let header_refs: Vec<&str> = headers.iter().map(String::as_str).collect();
        let row_meta: Vec<(String, bool)> = displayed.iter().map(|row| (row.key.clone(), table.selected.contains(&row.key))).collect();
        let editable_data_cols: Vec<&Column> = data_cols.iter().filter(|c| !matches!(c, Column::Quantity)).collect();
        let keys: Vec<String> = editable_data_cols.iter().map(|c| c.key()).collect();
        let bulk_labels: Vec<String> = editable_data_cols.iter().map(|c| c.label()).collect();
        if !keys.contains(&table.field) {
            table.field = Column::Value.key();
        }

        let catalog = project.footprint_catalog();
        let fp_keys: Vec<String> = catalog.iter().map(|d| footprint_key(&d.library, &d.id, d.revision)).collect();
        let fp_labels: Vec<String> = catalog.iter().map(|d| format!("{} · {} / {} r{}", d.name, d.library, d.id, d.revision)).collect();

        let visible_ids: BTreeSet<&str> = visible_components.iter().map(|r| r.component.as_str()).collect();
        let pending_visible_count = table.pending.keys().filter(|(comp_id, _)| visible_ids.contains(comp_id.as_str())).count();

        let (mut preview_bulk, mut preview_cells, mut discard_cells, mut apply, mut cancel, mut close, mut reveal_component) =
            (false, auto_preview_cells, false, false, false, false, false);
        let mut cell_clicked: Option<(usize, usize, bool, Modifiers)> = None;
        let mut row_clicked: Option<(usize, Modifiers)> = None;
        let mut inline_finished = false;
        let mut inline_footprint_picked: Option<(usize, usize, PendingValue)> = None;
        let prev_grouped = table.grouped;
        let prev_filter = table.editing.as_ref().map(|_| (table.filter.clone(), table.filter_mode));

        let focused_row = table
            .editing
            .as_ref()
            .and_then(|e| displayed.iter().position(|r| r.key == e.row_key))
            .or_else(|| table.active_cell.as_ref().and_then(|(rk, _)| displayed.iter().position(|r| r.key == *rk)));
        let reveal_now = std::mem::take(&mut table.reveal_active);

        let mut next_filter_widget_id = None;
        let mut next_bulk_value_widget_id = None;
        let closing = shell::dialog_width(ctx, "component_table", "Component fields", 1040., |ui| {
            // Toolbar: Filter input + Filter mode (Text / Query / Auto) + Group identical parts toggle.
            ui.horizontal_wrapped(|ui| {
                if controls::named_button(
                    ui,
                    table.pending.is_empty() && table.editing.is_none(),
                    "Single edits",
                    crate::dialog_target!("component_table", "single_edits"),
                )
                .on_hover_text("Apply or discard staged edits before returning to direct edits and Find and Replace")
                .clicked()
                {
                    table.spreadsheet = false;
                    table.grouped = false;
                    table.preview = None;
                    table.error = None;
                    table.notice = None;
                    table.active_cell = None;
                    if table.filter_mode != FilterMode::Text {
                        table.filter.clear();
                        table.filter_mode = FilterMode::Text;
                    }
                    ctx.request_repaint();
                }
                let search_width = 380.0_f32.min(ui.available_width().max(180.0));
                ui.allocate_ui(egui::vec2(search_width, pcbcraft_chrome::Tokens::get().control_height), |ui| {
                    let id = ui.scope_id().with("component_table_filter");
                    let resp = controls::search(ui, id, &mut table.filter, "Filter components", "Filter components");
                    next_filter_widget_id = Some(resp.id);
                });
                let mut mode_key = table.filter_mode.key().to_owned();
                let mode_options = [("text", "Text".to_owned()), ("query", "Query".to_owned()), ("auto", "Auto".to_owned())];
                properties::choice(ui, "Filter mode", "component_table_filter_mode", &mut mode_key, &mode_options);
                table.filter_mode = FilterMode::from_key(&mode_key);
                controls::named_checkbox(
                    ui,
                    &mut table.grouped,
                    "Group identical parts",
                    crate::dialog_target!("component_table", "group_identical"),
                );
            });

            // Explicit status & counts line (preserves exact wording in default ungrouped mode).
            ui.horizontal_wrapped(|ui| {
                if table.grouped {
                    ui.label(format!("{} components · {} groups shown · {} selected", rows.len(), displayed.len(), targets.len()));
                } else {
                    ui.label(format!("{} components · {} shown · {} selected", rows.len(), displayed.len(), targets.len()));
                }
                if active_query_filter {
                    ui.label(shell::dim("· object query"));
                }
                if pending_visible_count > 0 {
                    ui.label(shell::dim(format!(
                        "· {} pending cell edit{}",
                        pending_visible_count,
                        if pending_visible_count == 1 { "" } else { "s" }
                    )));
                }
                if selected_rows_count == 1 && !targets.is_empty() {
                    reveal_component = controls::named_button(ui, true, "Locate", crate::dialog_target!("component_table", "locate")).clicked();
                }
            });

            if let Some(qerr) = &query_error {
                ui.label(shell::error(qerr));
            }

            row_clicked = tables::selectable_edit_table(
                ui,
                SelectableEditTable {
                    id: "component_table",
                    headers: &header_refs,
                    empty: "No matching components",
                    height: 360.,
                    focused_row,
                    reveal: reveal_now,
                },
                &mut table.sort,
                &row_meta,
                |ui, r_idx, c_idx, selected| {
                    let row = &displayed[r_idx];
                    let col = &cols[c_idx];
                    let col_key = col.key();
                    let editable = col.is_editable(row.is_multi());
                    let handle = format!("dialog:component_table:cell:{}:{col_key}", row.key);
                    let is_editing = table.editing.as_ref().is_some_and(|e| e.row_key == row.key && e.col_key == col_key);
                    if is_editing {
                        let opened = table.editing.as_mut().is_some_and(|e| std::mem::take(&mut e.just_opened));
                        if *col == Column::Footprint {
                            let mut idx = row
                                .uniform_footprint_key(&col_key, &table.pending)
                                .and_then(|key| fp_keys.iter().position(|k| k == &key))
                                .unwrap_or(usize::MAX);
                            let options: Vec<(&str, &str)> = fp_keys.iter().zip(&fp_labels).map(|(k, l)| (k.as_str(), l.as_str())).collect();
                            if options.is_empty() {
                                inline_finished = true;
                            } else {
                                let state = tables::cell_choice(ui, ("component_table_fp_cell", &row.key), &mut idx, &options, opened, &handle);
                                match state {
                                    ChoiceCell::Picked => {
                                        if let Some(def) = catalog.get(idx) {
                                            inline_footprint_picked = Some((
                                                r_idx,
                                                c_idx,
                                                PendingValue::Footprint {
                                                    key: footprint_key(&def.library, &def.id, def.revision),
                                                    label: def.name.clone(),
                                                },
                                            ));
                                        }
                                        inline_finished = true;
                                    }
                                    ChoiceCell::Dismissed => inline_finished = true,
                                    ChoiceCell::Open => {}
                                }
                            }
                        } else if let Some(edit) = &mut table.editing {
                            let response = tables::cell_field(ui, &mut edit.draft, opened, &handle);
                            if response.changed() {
                                edit.touched = true;
                            }
                            if response.lost_focus() {
                                inline_finished = true;
                            }
                        }
                    } else {
                        let cell = row.cell_display(col, &table.pending);
                        let focused = table.active_cell.as_ref().is_some_and(|(rk, ck)| rk == &row.key && ck == &col_key);
                        let empty_label = format!("{} — {}", row.references, col.label());
                        let click_info = tables::selectable_cell(ui, &cell.text, &empty_label, selected, focused, cell.modified, editable, &handle);
                        if click_info.double_clicked || click_info.clicked {
                            cell_clicked = Some((r_idx, c_idx, click_info.double_clicked, click_info.modifiers));
                        }
                    }
                },
            );

            // Pending inline/pasted cell edit controls when staged cell edits exist.
            if pending_visible_count > 0 {
                ui.horizontal_wrapped(|ui| {
                    let label = format!("Preview {} cell edit{}", pending_visible_count, if pending_visible_count == 1 { "" } else { "s" });
                    preview_cells |= controls::named_button(ui, true, &label, crate::dialog_target!("component_table", "preview_cells")).clicked();
                    discard_cells =
                        controls::named_button(ui, true, "Discard cell edits", crate::dialog_target!("component_table", "discard_cells")).clicked();
                });
            }

            // Grouped-selection bulk edit controls (preserved verbatim for single-field batch edits).
            let options: Vec<(&str, String)> = keys.iter().zip(&bulk_labels).map(|(key, label)| (key.as_str(), label.clone())).collect();
            properties::choice(ui, "Field", "component_table_field", &mut table.field, &options);
            if table.field == Column::Footprint.key() {
                let footprints: Vec<(&str, String)> = fp_keys.iter().zip(&fp_labels).map(|(k, l)| (k.as_str(), l.clone())).collect();
                properties::choice(ui, "Footprint", "component_table_footprint", &mut table.footprint, &footprints);
            } else {
                ui.horizontal(|ui| {
                    let label = ui.label("New value");
                    ui.push_id("component_table_bulk_value", |ui| {
                        let resp = controls::text(ui, &mut table.value).labelled_by(label.id);
                        next_bulk_value_widget_id = Some(resp.id);
                    });
                });
            }
            preview_bulk = controls::enabled_button(ui, !targets.is_empty(), format!("Preview change to {} selected", targets.len())).clicked();

            if let Some(notice) = &table.notice {
                ui.label(shell::dim(notice));
            }
            if let Some(error) = &table.error {
                ui.label(shell::error(refusal(error, &rows)));
            }
            (apply, cancel) = table.review_controls(ui);
            close = controls::named_button(ui, true, "Close", crate::dialog_target!("component_table", "close")).clicked();
        });

        table.filter_widget_id = next_filter_widget_id;
        table.bulk_value_widget_id = next_bulk_value_widget_id;

        // Stage against the rows that owned the editor before changing the display or acting on
        // a preview. A click may report both focus loss and a second action in the same frame.
        let filter_changed = prev_filter.as_ref().is_some_and(|(filter, mode)| filter != &table.filter || *mode != table.filter_mode);
        let leaving_cell = inline_finished
            || table.grouped != prev_grouped
            || filter_changed
            || cell_clicked.is_some()
            || row_clicked.is_some()
            || preview_cells
            || preview_bulk
            || apply
            || reveal_component;
        let staged = if discard_cells || close || closing {
            true
        } else if let Some((r_idx, c_idx, fp_val)) = inline_footprint_picked {
            table.stage_cell(&displayed[r_idx], &cols[c_idx], fp_val)
        } else {
            !leaving_cell || table.commit_inline_edit(&displayed, &cols)
        };
        if !staged {
            table.grouped = prev_grouped;
            if let Some((filter, mode)) = prev_filter {
                table.filter = filter;
                table.filter_mode = mode;
            }
            self.dialog = Dialog::ComponentTable(table);
            ctx.request_repaint();
            return;
        }

        // Handle grouped mode toggle: remap selection cleanly between component keys and group keys.
        if table.grouped != prev_grouped {
            let selected_components: BTreeSet<String> = if prev_grouped {
                displayed
                    .iter()
                    .filter(|row| table.selected.contains(&row.key))
                    .flat_map(|row| row.members.iter().map(|m| m.component.clone()))
                    .collect()
            } else {
                table.selected.clone()
            };
            let next_displayed = build_display_rows(&filtered, table.grouped);
            table.selected = next_displayed
                .iter()
                .filter(|row| row.members.iter().any(|m| selected_components.contains(&m.component)))
                .map(|row| row.key.clone())
                .collect();
            table.anchor = None;
            table.active_cell = None;
            table.editing = None;
            table.sort = ColumnSort::default();
            table.preview = None;
        }

        if let Some((r_idx, c_idx, double_clicked, modifiers)) = cell_clicked {
            let keys_ref: Vec<&str> = displayed.iter().map(|row| row.key.as_str()).collect();
            let clicked_row_key = displayed[r_idx].key.clone();
            let clicked_col_key = cols[c_idx].key();
            let was_active = table.active_cell.as_ref().is_some_and(|(rk, ck)| *rk == clicked_row_key && *ck == clicked_col_key);
            if modifiers.shift || modifiers.command {
                click(&mut table.selected, &mut table.anchor, &keys_ref, r_idx, modifiers);
                table.active_cell = Some((clicked_row_key, clicked_col_key));
            } else if double_clicked || (was_active && cols[c_idx].is_editable(displayed[r_idx].is_multi())) {
                click(&mut table.selected, &mut table.anchor, &keys_ref, r_idx, Modifiers::NONE);
                table.begin_inline_edit(&displayed, &cols, r_idx, c_idx);
            } else {
                click(&mut table.selected, &mut table.anchor, &keys_ref, r_idx, Modifiers::NONE);
                table.active_cell = Some((clicked_row_key, clicked_col_key));
            }
        } else if let Some((index, modifiers)) = row_clicked {
            let keys_ref: Vec<&str> = displayed.iter().map(|row| row.key.as_str()).collect();
            click(&mut table.selected, &mut table.anchor, &keys_ref, index, modifiers);
            if let Some(row) = displayed.get(index)
                && let Some(col) = cols.first()
            {
                table.active_cell = Some((row.key.clone(), col.key()));
            }
        }

        if discard_cells {
            table.pending.clear();
            table.editing = None;
            table.preview = None;
            table.error = None;
            table.notice = None;
        }
        if cancel {
            table.preview = None;
        }
        if reveal_component && let Some(first) = targets.first() {
            match locate_component(&project, &first.component) {
                Some(dest) => match self.open_search_destination(ctx, table.source, &dest, true, true) {
                    Ok(_) => table.error = None,
                    Err(err) => table.error = Some(err),
                },
                None => table.error = Some(format!("{}: no placed schematic symbol to locate.", first.reference)),
            }
        }
        if preview_cells {
            let inputs = table.cell_inputs(&visible_components);
            match table.pending_edits(&project, &visible_components, &data_cols) {
                Ok(edits) => self.run_component_table_preview(&mut table, edits, inputs),
                Err(error) => {
                    table.preview = None;
                    table.error = Some(error);
                }
            }
        } else if preview_bulk {
            let column = data_cols.iter().find(|column| column.key() == table.field).cloned().unwrap_or(Column::Value);
            let inputs = table.bulk_inputs(&targets);
            let proposals = table.proposals(&Operation::Set(self.session.revision()), &column, &visible_components, &targets);
            match table.edits(&project, &proposals, &column) {
                Ok(edits) => self.run_component_table_preview(&mut table, edits, inputs),
                Err(error) => {
                    table.preview = None;
                    table.error = Some(error);
                }
            }
        }
        if apply && let Some(review) = table.preview.take() {
            let applied_components: Option<BTreeSet<String>> = match &review.inputs {
                PreviewInputs::Cells { visible_components, .. } => Some(visible_components.iter().cloned().collect()),
                PreviewInputs::Bulk { .. } => None,
            };
            self.run(SET_FIELDS, &json!({"edits": review.edits, "expected_revision": review.revision}));
            table.error = self.message.take();
            if table.error.is_none() {
                table.notice = None;
                if let Some(applied) = applied_components {
                    table.pending.retain(|(comp_id, _), _| !applied.contains(comp_id));
                    table.editing = None;
                }
            }
        }
        if !close && !closing {
            self.dialog = Dialog::ComponentTable(table);
        }
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use std::sync::Arc;

    /// F4: Ambiguous footprint aliases across two revisions sharing one name are rejected with
    /// a qualification hint, while an exact `library/id/revision` key resolves uniquely.
    #[test]
    fn resolve_footprint_paste_rejects_ambiguous_revisions_and_accepts_exact_key() {
        let mut session = pcbcraft_engine::Session::default();
        session.execute("project.new", &json!({})).unwrap();
        let mut package = session.project().unwrap().footprint_catalog().into_iter().find(|d| d.id == "resistor-0402").unwrap();
        Arc::make_mut(&mut package).name = "0402 Resistor".into();
        Arc::make_mut(&mut package).revision = 3;
        let mut newer = package.clone();
        Arc::make_mut(&mut newer).revision = 4;
        let catalog = [package, newer];
        let err = resolve_footprint_paste(&catalog, "0402 Resistor", "R1").unwrap_err();
        assert!(err.contains("ambiguous footprint"), "{err}");
        assert!(err.contains("basic-components/resistor-0402/3"), "{err}");
        assert!(err.contains("basic-components/resistor-0402/4"), "{err}");

        let err_id = resolve_footprint_paste(&catalog, "basic-components/resistor-0402", "R1").unwrap_err();
        assert!(err_id.contains("ambiguous footprint"), "{err_id}");

        let exact = resolve_footprint_paste(&catalog, "basic-components/resistor-0402/4", "R1").unwrap();
        assert_eq!(exact.revision, 4);
    }

    /// One independent row followed by a group of identical parts.
    fn budget_rows(group_size: usize) -> Vec<ComponentRow> {
        (0..=group_size)
            .map(|i| ComponentRow {
                component: format!("component-{}", i + 1),
                identity: ComponentIdentity::default(),
                reference: format!("R{}", i + 1),
                value: if i == 0 { "1k" } else { "2k" }.into(),
                tolerance: None,
                units: 1,
                fields: BTreeMap::new(),
                alternates: Vec::new(),
                bom_parts: Vec::new(),
                footprint: None,
            })
            .collect()
    }

    /// A refused keyboard commit keeps the original cell open and doesn't erase other drafts.
    #[test]
    fn grouped_inline_budget_refusal_keeps_the_editor_until_corrected() {
        let rows = budget_rows(2048);
        let displayed = build_display_rows(&rows.iter().collect::<Vec<_>>(), true);
        let cols = [Column::Value, Column::Standard("manufacturer"), Column::Standard("manufacturer_part_number")];
        let mut table = Table::default();
        assert!(table.stage_cell(&displayed[0], &cols[0], PendingValue::Text("3k".into())));
        let before = table.pending.clone();
        table.begin_inline_edit(&displayed, &cols, 1, 1);
        let active = table.active_cell.clone();
        let oversized = "x".repeat(513);
        table.editing.as_mut().unwrap().draft.clone_from(&oversized);
        let press = |table: &mut Table, key, modifiers| {
            let mut input = egui::InputState::default();
            input.events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
            table.inline_keys(&mut input, &displayed, &cols);
            assert!(input.events.is_empty());
        };
        for (key, modifiers) in [(Key::Tab, Modifiers::NONE), (Key::Tab, Modifiers::SHIFT), (Key::Enter, Modifiers::NONE)] {
            press(&mut table, key, modifiers);
            assert_eq!(table.active_cell, active);
            let edit = table.editing.as_ref().unwrap();
            assert_eq!(edit.draft, oversized);
            assert!(edit.just_opened);
            assert!(table.error.as_deref().unwrap().contains("1024 KiB"));
            assert_eq!(table.pending, before);
        }
        table.editing.as_mut().unwrap().draft = "Acme".into();
        press(&mut table, Key::Tab, Modifiers::NONE);
        assert!(table.error.is_none());
        assert_eq!(table.editing.as_ref().unwrap().col_key, cols[2].key());
        assert_eq!(table.pending.len(), 2049);
        assert_eq!(displayed[0].cell_display(&cols[0], &table.pending).text, "3k");
        assert_eq!(displayed[1].cell_display(&cols[1], &table.pending).text, "Acme");
    }

    #[test]
    fn grouped_paste_preflights_expanded_bytes_and_cells_atomically() {
        let mut session = pcbcraft_engine::Session::default();
        session.execute("project.new", &json!({})).unwrap();
        let project = session.project().unwrap();
        let rows = budget_rows(MAX_PASTE_ROWS);
        let displayed = build_display_rows(&rows.iter().collect::<Vec<_>>(), true);
        assert_eq!(displayed[1].members.len(), MAX_PASTE_ROWS);
        let mut table = Table::default();
        assert!(table.stage_cell(&displayed[0], &Column::Value, PendingValue::Text("3k".into())));
        let before = table.pending.clone();
        let grid = vec![vec!["4k".into()], vec!["x".repeat(MAX_PASTE_BYTES - 3)]];
        let error = table.apply_paste_grid(project, &displayed, &[Column::Value], 0, 0, &grid).unwrap_err();
        assert!(error.contains("KiB"), "{error}");
        assert_eq!(table.pending, before);
        let cols = [
            Column::Value,
            Column::Standard("manufacturer"),
            Column::Standard("mpn"),
            Column::Standard("datasheet"),
            Column::Standard("description"),
        ];
        let error = table.apply_paste_grid(project, &displayed, &cols, 1, 0, &[vec!["x".into(); 5]]).unwrap_err();
        assert!(error.contains("cell limit"), "{error}");
        assert_eq!(table.pending, before);
    }

    /// F6: Grouping many components with disjoint custom field names stays sparse (each key holds
    /// only that component's own non-empty fields, never a component-by-column dense matrix).
    #[test]
    fn build_display_rows_stays_sparse_with_disjoint_custom_fields() {
        let mut rows = Vec::with_capacity(256);
        for i in 0..256usize {
            let mut fields = BTreeMap::new();
            fields.insert(format!("custom-{i}"), pcbcraft_engine::schematic::fields::Field { name: format!("Attr{i}"), value: "yes".into() });
            rows.push(ComponentRow {
                component: format!("component-{i}"),
                identity: ComponentIdentity {
                    symbol_library: "starter".into(),
                    symbol_id: "resistor".into(),
                    symbol_revision: 1,
                    ..Default::default()
                },
                reference: format!("R{}", i + 1),
                value: "10k".into(),
                tolerance: None,
                units: 1,
                fields,
                alternates: Vec::new(),
                bom_parts: Vec::new(),
                footprint: None,
            });
        }
        for row in &rows {
            assert_eq!(group_key(row).fields.len(), 1);
        }
        let refs: Vec<&ComponentRow> = rows.iter().collect();
        let displayed = build_display_rows(&refs, true);
        assert_eq!(displayed.len(), 256);
    }
}
