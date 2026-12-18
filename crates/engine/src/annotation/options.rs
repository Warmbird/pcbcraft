//! Revision-local options and stable spatial ordering for annotation previews.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    CommandError, MAX_REFERENCE_NUMBER, Point, Project, SheetTarget,
    schematic::{GRID_NM, SymbolPlacement, check_reference, fields},
};

/// Reading order of an annotation preview. Renumber by position always reads across then down.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Order {
    #[default]
    AcrossThenDown,
    AcrossThenUp,
    UpThenAcross,
    DownThenAcross,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Origin {
    #[default]
    PartCenter,
    Designator,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Numbering {
    pub(super) start: Option<usize>,
    pub(super) suffix: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Source {
    #[default]
    Schematic,
    Board,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Side {
    Top,
    Bottom,
    TopThenBottom,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Options {
    pub(super) source: Source,
    pub(super) side: Option<Side>,
    pub(super) prefix_starts: BTreeMap<String, usize>,
    order: Order,
    origin: Origin,
    pub(super) renumber_unlocked: bool,
    pub(super) reset_duplicates: bool,
    pub(super) sheets: BTreeMap<Uuid, Numbering>,
}

/// Contract for disposable settings. Only the preview token, not a second copy of these values,
/// is sent to Apply.
pub(crate) fn schema() -> Value {
    json!({"type":"object", "additionalProperties":false,
        "description":"Omitting source selects schematic ordering. Side and prefix_starts require source: board; origin is accepted only for schematic ordering.",
        "examples":[{}, {"source":"schematic","origin":"designator"}, {"source":"board","side":"top","prefix_starts":{"R":100}}],
        "if":{"anyOf":[{"required":["source"]},{"required":["side"]},{"required":["prefix_starts"]}]},
        "then":{
            "required":["source"],
            "if":{"properties":{"source":{"const":"board"}}},
            "then":{"not":{"required":["origin"]}},
            "else":{"not":{"anyOf":[{"required":["side"]},{"required":["prefix_starts"]}]}}
        },
        "properties":{
        "source":{"type":"string","enum":["schematic","board"],"default":"schematic"},
        "side":{"type":"string","enum":["top","bottom","top_then_bottom"],"description":"Requires source: board."},
        "prefix_starts":{"type":"object","maxProperties":64,
            "propertyNames":{"minLength":1,"maxLength":4,"not":{"pattern":"[^A-Z]"}},
            "description":"Requires source: board. Starts apply only to the default numbering pool.",
            "additionalProperties":{"type":"integer","minimum":1,"maximum":MAX_REFERENCE_NUMBER}},
        "order":{"type":"string", "enum":["across_then_down","across_then_up","up_then_across","down_then_across"],"default":"across_then_down"},
        "origin":{"type":"string", "enum":["part_center","designator"],"default":"part_center","description":"Omit when source is board."},
        "renumber_unlocked":{"type":"boolean","default":false},
        "reset_duplicates":{"type":"boolean","default":false},
        "sheets":{"type":"object","maxProperties":crate::sheets::MAX_SHEETS,"propertyNames":{"format":"uuid"},"additionalProperties":{
            "type":"object","additionalProperties":false,"properties":{
                "start":{"type":"integer","minimum":1,"maximum":MAX_REFERENCE_NUMBER},
                "suffix":{"type":"string","maxLength":crate::schematic::MAX_REFERENCE}
            }
        }}
    }})
}

/// Normalize JSON Schema integral decimals/exponents (for example `1e2` or `100.0`) in the
/// allowed reference-number range before typed deserialization.
fn normalize_start(value: &mut Value) -> Result<(), String> {
    if value.as_u64().is_none()
        && let Some(number) = value.as_f64().filter(|n| n.fract() == 0.0 && (1.0..=1_000_000.0).contains(n))
    {
        *value = json!(number.to_string().parse::<u64>().map_err(|error| error.to_string())?);
    }
    Ok(())
}

/// Parse bounded schematic or board annotation options and reject invalid source-specific
/// fields (`side`, `prefix_starts`, `origin`), null starts/sides, duplicate sheet IDs, and
/// invalid suffix text. Final length is also checked after the suffix is joined to an actual
/// prefix and number.
pub(crate) fn parse(value: &Value) -> Result<Options, String> {
    if !value.is_object() {
        return Err("annotation options must be an object".into());
    }
    let mut normalized = value.clone();
    if let Some(sheets) = normalized.get_mut("sheets") {
        let sheets = sheets.as_object_mut().ok_or("annotation sheet overrides must be an object")?;
        if sheets.len() > crate::sheets::MAX_SHEETS {
            return Err("too many sheet numbering overrides".into());
        }
        let mut ids = BTreeSet::new();
        for (key, numbering) in sheets.iter_mut() {
            let id =
                crate::netlist::parse_hyphenated(key).ok_or_else(|| format!("invalid annotation sheet UUID `{key}`: expected hyphenated UUID"))?;
            // Validate the original keys before deserialization can overwrite an equal UUID.
            if !ids.insert(id) {
                return Err(format!("duplicate annotation sheet UUID `{id}`"));
            }
            let Some(numbering) = numbering.as_object_mut() else {
                return Err("invalid sheet numbering override".into());
            };
            if let Some(start) = numbering.get_mut("start") {
                if start.is_null() {
                    return Err("invalid sheet numbering override".into());
                }
                normalize_start(start)?;
            }
        }
    }
    if let Some(starts) = normalized.get_mut("prefix_starts") {
        let starts = starts.as_object_mut().ok_or("invalid board annotation options")?;
        if starts.len() > 64 {
            return Err("invalid board annotation options".into());
        }
        for start in starts.values_mut() {
            normalize_start(start)?;
        }
    }
    let options: Options = serde_json::from_value(normalized).map_err(|error| format!("invalid annotation options: {error}"))?;
    if value.get("side").is_some_and(Value::is_null)
        || options.source == Source::Schematic && (value.get("side").is_some() || value.get("prefix_starts").is_some())
        || options.source == Source::Board && value.get("origin").is_some()
        || options.prefix_starts.len() > 64
        || options.prefix_starts.iter().any(|(prefix, start)| {
            !(1..=4).contains(&prefix.len()) || !prefix.bytes().all(|b| b.is_ascii_uppercase()) || !(1..=MAX_REFERENCE_NUMBER).contains(start)
        })
    {
        return Err("invalid board annotation options".into());
    }
    if options.renumber_unlocked && options.reset_duplicates {
        return Err("`renumber_unlocked` and `reset_duplicates` cannot be combined".into());
    }
    for numbering in options.sheets.values() {
        if numbering.start.is_some_and(|start| !(1..=MAX_REFERENCE_NUMBER).contains(&start)) {
            return Err(format!("annotation start must be between 1 and {MAX_REFERENCE_NUMBER}"));
        }
        if !numbering.suffix.is_empty() {
            check_reference(&numbering.suffix)?;
        }
    }
    Ok(options)
}

impl Options {
    /// Require a physical board for board-ordered previews and refuse mistyped or out-of-scope
    /// sheet UUIDs instead of silently ignoring overrides.
    pub(super) fn check_scope(&self, project: &Project, scope: Option<SheetTarget>) -> Result<(), CommandError> {
        if self.source == Source::Board && project.board_target().is_none() {
            return Err(CommandError::Unavailable("no physical board is available for annotation".into()));
        }
        for id in self.sheets.keys() {
            if !project.sheets().any(|sheet| sheet.target.sheet == *id) {
                return Err(CommandError::NotFound(format!("unknown annotation sheet `{id}`")));
            }
            if scope.is_some_and(|scope| scope.sheet != *id) {
                return Err(CommandError::InvalidParams(format!("annotation sheet `{id}` is outside preview scope")));
            }
        }
        Ok(())
    }

    /// Use the unit center or the same drawing-space reference anchor used by the canvas.
    pub(super) fn point(&self, unit: &SymbolPlacement) -> Point {
        match self.origin {
            Origin::PartCenter => unit.position,
            Origin::Designator => {
                let offset = fields::reference_offset(unit, || fields::field_body_bounds(unit));
                Point { x_nm: unit.position.x_nm + offset.x_nm, y_nm: unit.position.y_nm + offset.y_nm }
            }
        }
    }

    /// The row and column of a schematic anchor in the chosen reading order.
    pub(super) fn key(&self, at: Point) -> (i64, i64) {
        self.order.key(at)
    }

    /// The shared board reading key of a placed part in the chosen reading order.
    pub(super) fn board_key(&self, bottom: bool, at: Point, part: u64) -> ReadingKey {
        board_reading_key(self.order, bottom, at, part)
    }
}

impl Order {
    /// Sort by the nearest default schematic grid line on the principal axis, then by the
    /// exact coordinate in each lane. Positive Y points down; stable part ID breaks ties.
    fn key(self, at: Point) -> (i64, i64) {
        match self {
            Order::AcrossThenDown => (bin(at.y_nm), at.x_nm),
            Order::AcrossThenUp => (-bin(at.y_nm), at.x_nm),
            Order::UpThenAcross => (bin(at.x_nm), -at.y_nm),
            Order::DownThenAcross => (bin(at.x_nm), at.y_nm),
        }
    }
}

/// Side (0 top, 1 bottom), row, column and stable part instance ID, compared in that order.
pub(crate) type ReadingKey = (usize, i64, i64, u64);

/// The one board reading order. Board-ordered annotation (`annotate.preview` with
/// `source: board`) and Renumber by position (`pcb.preview_reference_renumber`, always
/// `across_then_down`) both sort placed parts with this key, so the two commands can never
/// number them differently: top before bottom, then the row and column of `order` over the
/// footprint origin in top-view board coordinates (positive Y down, rows grouped on the nearest
/// 1.27 mm line), then the stable part instance ID.
pub(crate) fn board_reading_key(order: Order, bottom: bool, at: Point, part: u64) -> ReadingKey {
    let (row, column) = order.key(at);
    (usize::from(bottom), row, column, part)
}

/// Round signed nanometers to the nearest grid line, with exact midpoints toward positive infinity.
fn bin(nm: i64) -> i64 {
    (nm + GRID_NM / 2).div_euclid(GRID_NM)
}
