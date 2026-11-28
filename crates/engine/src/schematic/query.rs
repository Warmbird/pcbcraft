//! Read-only filtering of authored schematic part instances and their placed units.

use crate::{
    Project, Session, SheetTarget,
    identity::Kind,
    query::{self, Comparison, Expression, ExpressionKind, ParseError, Predicate, TextField},
};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt,
    sync::{Arc, Weak},
};
use uuid::Uuid;

/// One placed schematic unit, addressed by its UUID and owning sheet document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitMatch {
    pub sheet: SheetTarget,
    pub id: Uuid,
}

/// One matching part instance, with all its placed units in the queried scope.
#[derive(Debug, PartialEq, Eq)]
pub struct PartMatch {
    pub id: Uuid,
    pub units: Vec<UnitMatch>,
}

/// Authored sheets to search; project scope does not expand repeated sheet occurrences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Project(Uuid),
    Sheet(SheetTarget),
}

/// Complete, UUID-ordered part matches for one scope and revision.
#[derive(Debug)]
pub struct Matches {
    target: Target,
    revision: u64,
    parts: query::paging::Pages<PartMatch>,
    snapshot: Weak<Project>,
    session: Weak<()>,
}

impl Matches {
    /// The addressed project or sheet document searched.
    pub fn target(&self) -> Target {
        self.target
    }

    /// The runtime revision that supplied the matches.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The captured query text used to produce these matches.
    pub fn query_text(&self) -> &str {
        self.parts.text()
    }

    /// All parts in ascending UUID-byte order. Units remain grouped under their owning part.
    pub fn parts(&self) -> &[PartMatch] {
        self.parts.rows()
    }

    /// Read an immutable page from this exact result; stale sessions or foreign cursors refuse.
    pub fn page(
        &self,
        session: &Session,
        size: usize,
        after: Option<&query::paging::Cursor>,
    ) -> Result<query::paging::Page<'_, PartMatch>, query::paging::Error> {
        self.parts.page(size, after, self.is_current(session))
    }

    /// Reject a different session, reopened project or changed/replaced snapshot. Keeping a
    /// result does not retain old model data or grant permission to edit it.
    pub fn is_current(&self, session: &Session) -> bool {
        self.revision == session.revision()
            && self.session.ptr_eq(&Arc::downgrade(&session.clearance_identity))
            && session.snapshot().is_some_and(|snapshot| self.snapshot.ptr_eq(&Arc::downgrade(&snapshot)))
    }
}

/// A complete refusal. Predicate offsets are zero-based bytes at the expression span's start.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    Syntax(ParseError),
    UnknownTarget,
    MissingObjectIdentity,
    UnknownKind { value: String, offset: usize },
    UnknownProperty { property: String, offset: usize },
    WrongPropertyType { property: String, offset: usize },
    UnsupportedPredicate { offset: usize },
}

impl fmt::Display for Error {
    /// Include the original byte position for syntax and predicate errors.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(error) => fmt::Display::fmt(error, f),
            Self::UnknownTarget => f.write_str("The addressed schematic scope is not open in this session."),
            Self::MissingObjectIdentity => f.write_str("A matched schematic object has no permanent UUID."),
            Self::UnknownKind { value, offset } => write!(f, "byte {offset}: unknown schematic kind {value:?}"),
            Self::UnknownProperty { property, offset } => write!(f, "byte {offset}: unknown part property {property:?}"),
            Self::WrongPropertyType { property, offset } => write!(f, "byte {offset}: part property {property:?} requires quoted text"),
            Self::UnsupportedPredicate { offset } => write!(f, "byte {offset}: predicate is not supported for schematic parts"),
        }
    }
}

impl std::error::Error for Error {}

impl Session {
    /// Search the addressed schematic for matching part instances, with stable unit UUIDs.
    /// All syntax and predicate support is checked before traversal. This reads authored text,
    /// not a formatted value badge, live library search, electrical graph or placed board pose.
    pub fn query_schematic_parts(&self, target: Target, text: &str) -> Result<Matches, Error> {
        let syntax = query::parse(text).map_err(Error::Syntax)?;
        let snapshot = self.snapshot().ok_or(Error::UnknownTarget)?;
        let (project, sheet) = match target {
            Target::Project(project) => (project, None),
            Target::Sheet(sheet) => (sheet.project, Some(sheet)),
        };
        if snapshot.id() != project || sheet.is_some_and(|target| !snapshot.sheets().any(|sheet| sheet.target == target)) {
            return Err(Error::UnknownTarget);
        }
        let filter = Filter::bind(&syntax.expression)?;
        Ok(Matches {
            target,
            revision: self.revision(),
            parts: query::paging::Pages::new(text, self.revision(), collect(&snapshot, sheet, &filter)?, |part| (0, part.id)),
            snapshot: Arc::downgrade(&snapshot),
            session: Arc::downgrade(&self.clearance_identity),
        })
    }
}

/// Group only authored unit placements, testing a part's shared fields once. Project-owned
/// package intent wins over legacy physical assignment; no library or geometry is resolved.
fn collect(project: &Project, target: Option<SheetTarget>, filter: &Filter<'_>) -> Result<Vec<PartMatch>, Error> {
    let assignments = project.package_assignments();
    let legacy: BTreeMap<_, _> = project
        .board
        .footprints()
        .iter()
        .filter(|f| f.library.is_some() && f.mapping.is_some())
        .map(|f| (f.component, f.definition.as_str()))
        .collect();
    let mut matches = BTreeMap::new();
    for sheet in project.sheets.iter() {
        let address = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        if target.is_some_and(|target| target != address) {
            continue;
        }
        for unit in sheet.symbols.iter() {
            let matched = match matches.entry(unit.component) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let Some(part) = project.component(unit) else {
                        entry.insert(None);
                        continue;
                    };
                    let footprint = assignments
                        .get(&unit.component)
                        .map(|assignment| assignment.definition.as_str())
                        .or_else(|| legacy.get(&unit.component).copied());
                    let matched = if filter.accepts(part.value(), part.reference(), footprint) {
                        let id = project.object_uuid(Kind::PartInstance, unit.component).ok_or(Error::MissingObjectIdentity)?;
                        Some(PartMatch { id, units: Vec::new() })
                    } else {
                        None
                    };
                    entry.insert(matched)
                }
            };
            if let Some(matched) = matched {
                let id = project.object_uuid(Kind::Symbol, unit.ordinal).ok_or(Error::MissingObjectIdentity)?;
                matched.units.push(UnitMatch { sheet: address, id });
            }
        }
    }
    Ok(matches
        .into_values()
        .flatten()
        .map(|mut part| {
            part.units.sort_unstable_by_key(|unit| unit.id);
            part
        })
        .collect())
}

enum Field {
    Value,
    Reference,
    Footprint,
}

enum Filter<'a> {
    Constant(bool),
    Text(Field, bool, &'a str),
    Not(Box<Filter<'a>>),
    All(Vec<Filter<'a>>),
    Any(Vec<Filter<'a>>),
}

impl<'a> Filter<'a> {
    /// Bind every branch, including unreachable branches, before visiting the model.
    fn bind(expr: &'a Expression) -> Result<Self, Error> {
        let offset = expr.span.start;
        let text = |field, comparison, value| Self::Text(field, comparison == Comparison::Equal, value);
        Ok(match &expr.kind {
            ExpressionKind::Constant(value) => Self::Constant(*value),
            ExpressionKind::Not(child) => Self::Not(Box::new(Self::bind(child)?)),
            ExpressionKind::And(children) => Self::All(children.iter().map(Self::bind).collect::<Result<_, _>>()?),
            ExpressionKind::Or(children) => Self::Any(children.iter().map(Self::bind).collect::<Result<_, _>>()?),
            ExpressionKind::Predicate(Predicate::Text { field, comparison, value }) => match field {
                TextField::Value => text(Field::Value, *comparison, value.as_str()),
                TextField::PartReference => text(Field::Reference, *comparison, value.as_str()),
                TextField::Footprint => text(Field::Footprint, *comparison, value.as_str()),
                TextField::Kind if value == "part" => Self::Constant(*comparison == Comparison::Equal),
                TextField::Kind => return Err(Error::UnknownKind { value: value.clone(), offset }),
                _ => return Err(Error::UnsupportedPredicate { offset }),
            },
            ExpressionKind::Predicate(Predicate::StringProperty { property, comparison, value }) => {
                text(Self::property(property, offset)?, *comparison, value.as_str())
            }
            ExpressionKind::Predicate(Predicate::Area { .. }) => return Err(Error::UnsupportedPredicate { offset }),
            ExpressionKind::Predicate(Predicate::Number { property, .. }) => {
                Self::property(property, offset)?;
                return Err(Error::WrongPropertyType { property: property.clone(), offset });
            }
        })
    }

    /// Resolve an authored text property key without converting or inferring numeric types.
    fn property(property: &str, offset: usize) -> Result<Field, Error> {
        match property {
            "value" => Ok(Field::Value),
            "part_reference" => Ok(Field::Reference),
            "footprint" => Ok(Field::Footprint),
            _ => Err(Error::UnknownProperty { property: property.to_owned(), offset }),
        }
    }

    /// Match exact authored text. Missing footprint intent is not equal to any string.
    fn accepts(&self, value: &str, reference: &str, footprint: Option<&str>) -> bool {
        match self {
            Self::Constant(value) => *value,
            Self::Text(field, equal, query) => {
                let text = match field {
                    Field::Value => Some(value),
                    Field::Reference => Some(reference),
                    Field::Footprint => footprint,
                };
                (text == Some(*query)) == *equal
            }
            Self::Not(child) => !child.accepts(value, reference, footprint),
            Self::All(children) => children.iter().all(|child| child.accepts(value, reference, footprint)),
            Self::Any(children) => children.iter().any(|child| child.accepts(value, reference, footprint)),
        }
    }
}

#[cfg(test)]
mod tests;
