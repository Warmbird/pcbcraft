//! Component table rows: one per physical component in project order, so a multi-unit part is
//! one row. The GUI table and MCP clients read the same rows and edit them with `part.set_fields`.
use crate::{
    Command, CommandError, Project, Session, SheetTarget,
    query::{self, Comparison, Expression, ExpressionKind, ParseError, Predicate, TextField},
    schematic::{fields::Field, search::compare_decimals},
};
use pcbcraft_units::quantity::Quantity;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
};
use uuid::Uuid;

/// List every physical component with the fields `part.set_fields` edits.
pub const INSPECT_FIELDS: &str = "part.inspect_fields";

/// Discoverable through the ordinary engine catalog by GUI and MCP clients.
pub(crate) const COMMAND: Command = Command {
    id: INSPECT_FIELDS,
    title: "Inspect Component Fields",
    summary: "List each physical component in project order with reference, value, placed unit count, fields and footprint assignment. Rows also carry tolerance when stated, ranked alternate parts when listed, and attached BOM-only parts when present. A multi-unit part is one row. Reading changes nothing; edit the rows with part.set_fields.",
    params: &[],
};

/// Stable engine-provided definition and part-selection identity for grouping identical parts.
/// Omitted from `part.inspect_fields` JSON output so the wire schema stays unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct ComponentIdentity {
    pub symbol_library: String,
    pub symbol_id: String,
    pub symbol_revision: u32,
    pub part_definition: Option<(String, String, u32)>,
    pub part_package: Option<String>,
    pub part_manufacturer: Option<(String, String, u32)>,
    pub part_requirements: Option<String>,
}

/// Error returned when evaluating an object-query filter over component rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComponentFilterError {
    /// The query string failed to parse as an object-query expression.
    Parse(ParseError),
    /// The query parsed, but a required project index (such as classified nets) could not be built.
    Unavailable(String),
}

impl std::fmt::Display for ComponentFilterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(err) => write!(f, "{err}"),
            Self::Unavailable(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for ComponentFilterError {}

/// One physical component, however many schematic units of it are placed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ComponentRow {
    /// Stable `component-N` identity that `part.set_fields` addresses.
    pub component: String,
    /// Stable symbol and pinned part-selection identity for grouping identical parts.
    #[serde(skip)]
    pub identity: ComponentIdentity,
    pub reference: String,
    /// The value as the symbol inspector shows it; submitting it unchanged keeps the value.
    pub value: String,
    /// The `pcbcraft:tolerance` as percent text, as `part.set_fields` takes it; omitted when the
    /// part states none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<String>,
    /// Placed schematic units across every sheet.
    pub units: usize,
    /// Component fields by stable ID, in the shape `part.set_fields` writes.
    pub fields: BTreeMap<String, Field>,
    /// Ranked alternate manufacturer parts, in the shape `part.set_fields` writes; omitted when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub alternates: Vec<super::alternates::Alternate>,
    /// BOM-only parts (screws, standoffs, mechanical hardware) attached to this component; omitted when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bom_parts: Vec<super::bom_parts::BomPart>,
    /// The package choice, or a physical legacy placement's package; None when unassigned.
    pub footprint: Option<FootprintRow>,
}

/// The pinned package a component is assigned to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FootprintRow {
    pub library: String,
    pub definition: String,
    pub definition_revision: u32,
    /// The pinned definition's display name, or its ID when the definition is not loaded.
    pub name: String,
}

impl Project {
    /// One row per part instance in project order. Units are counted, never listed, so the
    /// table edits each physical component once.
    pub fn component_rows(&self) -> Vec<ComponentRow> {
        let assignments = self.effective_package_assignments();
        let mut units = BTreeMap::<u64, usize>::new();
        for symbol in self.all_symbols() {
            *units.entry(symbol.component).or_default() += 1;
        }
        self.components
            .values()
            .map(|part| ComponentRow {
                component: part.id(),
                identity: ComponentIdentity {
                    symbol_library: part.definition.library.clone(),
                    symbol_id: part.definition.id.clone(),
                    symbol_revision: part.definition.revision(),
                    part_definition: part.part.as_ref().map(|sel| {
                        let r = sel.resolved.definition.reference();
                        (r.library, r.id, r.revision)
                    }),
                    part_package: part.part.as_ref().and_then(|sel| sel.package.clone()),
                    part_manufacturer: part.part.as_ref().and_then(|sel| {
                        sel.manufacturer.as_ref().map(|m| {
                            let r = m.reference();
                            (r.library, r.id, r.revision)
                        })
                    }),
                    part_requirements: part
                        .part
                        .as_ref()
                        .and_then(|sel| (!sel.requirements.is_empty()).then(|| serde_json::to_string(&sel.requirements).unwrap_or_default())),
                },
                reference: part.reference.clone(),
                value: part.display_value().into_owned(),
                tolerance: part.part.as_ref().and_then(super::Selection::tolerance),
                units: units.get(&part.ordinal).copied().unwrap_or_default(),
                fields: part.metadata.fields.clone(),
                alternates: part.alternates.clone(),
                bom_parts: part.bom_parts.clone(),
                footprint: assignments.get(&part.ordinal).map(|assignment| FootprintRow {
                    name: self.assignment_definition(&assignment.key()).map_or_else(|| assignment.definition.clone(), |d| d.name.clone()),
                    library: assignment.library.clone(),
                    definition: assignment.definition.clone(),
                    definition_revision: assignment.definition_revision,
                }),
            })
            .collect()
    }

    /// Filter `rows` (from [`Self::component_rows`]) using an object-query expression parsed by
    /// `crate::query::parse`. Returns matching indices in `rows`'s order without mutating project
    /// state, revision or undo history. Propagates index-construction errors instead of treating
    /// failed lookups as empty sets.
    pub fn filter_component_rows(&self, rows: &[ComponentRow], query_text: &str) -> Result<Vec<usize>, ComponentFilterError> {
        let parsed = query::parse(query_text.trim()).map_err(ComponentFilterError::Parse)?;
        let needs = QueryNeeds::from_expression(&parsed.expression);
        let index = ComponentQueryIndex::build(self, needs).map_err(ComponentFilterError::Unavailable)?;
        Ok(rows.iter().enumerate().filter_map(|(i, row)| index.matches_expression(row, &parsed.expression).then_some(i)).collect())
    }
}

/// Which project-wide indices an object query needs so simple value/field queries avoid
/// building connectivity or net-class maps.
#[derive(Clone, Copy, Default)]
struct QueryNeeds {
    sheets: bool,
    unit_references: bool,
    nets: bool,
    net_classes: bool,
    part_groups: bool,
    layers: bool,
}

impl QueryNeeds {
    fn from_expression(expr: &Expression) -> Self {
        let mut needs = Self::default();
        needs.visit(expr);
        needs
    }

    fn visit(&mut self, expr: &Expression) {
        match &expr.kind {
            ExpressionKind::Constant(_) => {}
            ExpressionKind::Not(child) => self.visit(child),
            ExpressionKind::And(children) | ExpressionKind::Or(children) => {
                for child in children {
                    self.visit(child);
                }
            }
            ExpressionKind::Predicate(Predicate::Text { field, .. }) => match field {
                TextField::Sheet => self.sheets = true,
                TextField::PartReference => self.unit_references = true,
                TextField::Net => self.nets = true,
                TextField::NetClass => self.net_classes = true,
                TextField::PartGroup => self.part_groups = true,
                TextField::Layer => self.layers = true,
                TextField::Kind | TextField::Value | TextField::Footprint | TextField::Text => {}
            },
            ExpressionKind::Predicate(Predicate::Field { .. } | Predicate::Number { .. }) => {}
        }
    }
}

/// Precomputed per-component lookup maps for evaluating one parsed query across component rows.
struct ComponentQueryIndex<'a> {
    sheets: BTreeMap<u64, BTreeSet<String>>,
    unit_references: BTreeMap<u64, Vec<String>>,
    nets: BTreeMap<u64, BTreeSet<String>>,
    net_classes: BTreeMap<u64, BTreeSet<&'a str>>,
    part_groups: BTreeMap<u64, Vec<&'a str>>,
    layers: BTreeMap<u64, &'static str>,
}

impl<'a> ComponentQueryIndex<'a> {
    fn build(project: &'a Project, needs: QueryNeeds) -> Result<Self, String> {
        let mut sheets = BTreeMap::<u64, BTreeSet<String>>::new();
        let mut unit_references = BTreeMap::<u64, Vec<String>>::new();
        let mut nets = BTreeMap::<u64, BTreeSet<String>>::new();
        let mut net_classes = BTreeMap::<u64, BTreeSet<&'a str>>::new();
        let mut part_groups = BTreeMap::<u64, Vec<&'a str>>::new();
        let mut layers = BTreeMap::<u64, &'static str>::new();

        if needs.sheets || needs.unit_references || needs.nets || needs.net_classes {
            let class_names: BTreeMap<Uuid, &str> = if needs.net_classes {
                project.net_classes().definitions.iter().map(|def| (def.id, def.name.as_str())).collect()
            } else {
                BTreeMap::new()
            };
            let classified_terminals =
                if class_names.is_empty() { BTreeMap::new() } else { project.classified_terminals().map_err(|err| err.to_string())? };
            let net_class_names_by_net: BTreeMap<Uuid, Vec<&str>> = if classified_terminals.is_empty() {
                BTreeMap::new()
            } else {
                project
                    .net_registry
                    .records
                    .iter()
                    .filter(|record| !record.class_bindings.is_empty())
                    .map(|record| {
                        let names = record.class_bindings.iter().filter_map(|binding| class_names.get(&binding.class).copied()).collect();
                        (record.id, names)
                    })
                    .collect()
            };

            for sheet in project.sheets.iter() {
                let sheet_uuid = if needs.sheets { Some(sheet.sheet_id.to_string()) } else { None };
                let projected = if needs.nets { project.for_sheet(SheetTarget { project: project.id(), sheet: sheet.sheet_id }) } else { None };
                let connectivity = projected.as_ref().map(|p| p.connectivity());
                for symbol in sheet.symbols.iter() {
                    if let Some(uuid) = &sheet_uuid {
                        let entry = sheets.entry(symbol.component).or_default();
                        entry.insert(sheet.sheet_name.clone());
                        entry.insert(uuid.clone());
                    }
                    if needs.unit_references {
                        let base_ref = project.reference(symbol);
                        let display_ref = symbol.display_reference(&base_ref);
                        if display_ref != base_ref {
                            unit_references.entry(symbol.component).or_default().push(display_ref);
                        }
                    }
                    if let Some(connectivity) = &connectivity {
                        let entry = nets.entry(symbol.component).or_default();
                        for terminal in symbol.terminals() {
                            if let Some(net_index) = connectivity.net_index_for(terminal) {
                                // The display fallback for an unnamed stub isn't an electrical name.
                                if let Some(primary) = connectivity.borrowed_net_name(net_index).filter(|name| !name.is_empty()) {
                                    entry.insert(primary.to_owned());
                                }
                                for name in connectivity.net_names(net_index) {
                                    if !name.is_empty() {
                                        entry.insert(name.clone());
                                    }
                                }
                            }
                        }
                    }
                    if !classified_terminals.is_empty() {
                        for pin in symbol.unit_definition().pins() {
                            if let Some(net_id) = classified_terminals.get(&(symbol.component, pin.number.clone()))
                                && let Some(names) = net_class_names_by_net.get(net_id)
                            {
                                net_classes.entry(symbol.component).or_default().extend(names.iter().copied());
                            }
                        }
                    }
                }
            }
        }

        if needs.part_groups {
            let group_names: BTreeMap<Uuid, &str> = project.part_groups().groups.iter().map(|group| (group.id, group.name.as_str())).collect();
            for &ordinal in project.components.keys() {
                let names: Vec<&str> = project.groups_of_part_instance(ordinal).filter_map(|id| group_names.get(&id).copied()).collect();
                if !names.is_empty() {
                    part_groups.insert(ordinal, names);
                }
            }
        }

        if needs.layers {
            for &ordinal in project.components.keys() {
                if let Some(fp) = project.board.footprint_for_part_instance(ordinal) {
                    layers.insert(ordinal, if fp.bottom { "B.Cu" } else { "F.Cu" });
                }
            }
        }

        Ok(Self { sheets, unit_references, nets, net_classes, part_groups, layers })
    }

    fn ordinal(component: &str) -> Option<u64> {
        component.strip_prefix("component-")?.parse::<u64>().ok()
    }

    fn matches_expression(&self, row: &ComponentRow, expr: &Expression) -> bool {
        match &expr.kind {
            ExpressionKind::Constant(value) => *value,
            ExpressionKind::Not(child) => !self.matches_expression(row, child),
            ExpressionKind::And(children) => children.iter().all(|child| self.matches_expression(row, child)),
            ExpressionKind::Or(children) => children.iter().any(|child| self.matches_expression(row, child)),
            ExpressionKind::Predicate(predicate) => self.matches_predicate(row, predicate),
        }
    }

    fn matches_predicate(&self, row: &ComponentRow, predicate: &Predicate) -> bool {
        match predicate {
            Predicate::Text { field, comparison, value } => self.matches_text(row, *field, *comparison, value),
            Predicate::Field { name, comparison, value } => {
                let actual = row
                    .fields
                    .iter()
                    .find(|(id, field)| id.eq_ignore_ascii_case(name) || field.name.eq_ignore_ascii_case(name))
                    .map(|(_, field)| field.value.as_str())
                    .or_else(|| name.eq_ignore_ascii_case("tolerance").then_some(row.tolerance.as_deref()).flatten())
                    .unwrap_or("");
                let is_equal = actual == value;
                if *comparison == Comparison::Equal { is_equal } else { !is_equal }
            }
            Predicate::Number { property, comparison, value } => self.matches_number(row, property, *comparison, value),
        }
    }

    fn matches_text(&self, row: &ComponentRow, field: TextField, comparison: Comparison, target: &str) -> bool {
        let ordinal = Self::ordinal(&row.component);
        let is_equal = match field {
            TextField::Kind => target == "component" || target == "symbol",
            TextField::Layer => {
                let actual = ordinal.and_then(|id| self.layers.get(&id).copied()).unwrap_or("");
                actual == target
            }
            TextField::Sheet => match ordinal.and_then(|id| self.sheets.get(&id)) {
                Some(names) if !names.is_empty() => names.contains(target),
                _ => target.is_empty(),
            },
            TextField::PartReference => {
                row.reference == target || ordinal.and_then(|id| self.unit_references.get(&id)).is_some_and(|refs| refs.iter().any(|r| r == target))
            }
            TextField::Value => row.value == target,
            TextField::Footprint => match &row.footprint {
                Some(fp) => fp.name == target || fp.definition == target || format!("{}/{}", fp.library, fp.definition) == target,
                None => target.is_empty(),
            },
            TextField::PartGroup => match ordinal.and_then(|id| self.part_groups.get(&id)) {
                Some(groups) if !groups.is_empty() => groups.contains(&target),
                _ => target.is_empty(),
            },
            TextField::Net => match ordinal.and_then(|id| self.nets.get(&id)) {
                Some(nets) if !nets.is_empty() => nets.contains(target),
                _ => target.is_empty(),
            },
            TextField::NetClass => match ordinal.and_then(|id| self.net_classes.get(&id)) {
                Some(classes) if !classes.is_empty() => classes.contains(target),
                _ => target.is_empty(),
            },
            TextField::Text => {
                row.reference == target
                    || row.value == target
                    || row.tolerance.as_deref() == Some(target)
                    || row.fields.values().any(|f| f.value == target)
            }
        };
        if comparison == Comparison::Equal { is_equal } else { !is_equal }
    }

    fn matches_number(&self, row: &ComponentRow, property: &str, comparison: Comparison, target: &str) -> bool {
        let owned;
        let raw = if property.eq_ignore_ascii_case("units") {
            owned = row.units.to_string();
            owned.as_str()
        } else if property.eq_ignore_ascii_case("alternates") {
            owned = row.alternates.len().to_string();
            owned.as_str()
        } else if let Some((_, field)) =
            row.fields.iter().find(|(id, field)| id.eq_ignore_ascii_case(property) || field.name.eq_ignore_ascii_case(property))
        {
            field.value.trim().strip_suffix('%').unwrap_or(field.value.as_str())
        } else if property.eq_ignore_ascii_case("tolerance")
            && let Some(tol) = row.tolerance.as_deref()
        {
            tol.trim().strip_suffix('%').unwrap_or(tol)
        } else {
            return false;
        };
        let Ok(normalized) = Quantity::Ratio.parse(raw) else { return false };
        let Some(ord) = compare_decimals(normalized.value(), target) else { return false };
        match comparison {
            Comparison::Equal => ord == Ordering::Equal,
            Comparison::NotEqual => ord != Ordering::Equal,
            Comparison::Less => ord == Ordering::Less,
            Comparison::LessOrEqual => ord != Ordering::Greater,
            Comparison::Greater => ord == Ordering::Greater,
            Comparison::GreaterOrEqual => ord != Ordering::Less,
        }
    }
}

impl Session {
    /// Read the component rows at the current revision without touching history.
    pub(crate) fn inspect_part_fields(&self) -> Result<Value, CommandError> {
        Ok(json!({"revision": self.revision, "components": self.open_project()?.component_rows()}))
    }
}
