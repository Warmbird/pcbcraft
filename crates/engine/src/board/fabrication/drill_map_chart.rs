//! Optional drill-map annotations derived from the drill writer's tool chart.

use super::{DrillChart, DrillPlating, Gerber};
use crate::{CommandError, Session, board::silkscreen, schematic::Point};
use geo_index::rtree::{RTreeBuilder, RTreeIndex, sort::HilbertSort};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    sync::Arc,
};

pub const SET_DRILL_MAP_SYMBOLS: &str = "pcb.set_drill_map_symbols";
pub(crate) type Overrides = BTreeMap<String, String>;
// A canonical positive decimal i64. Each 19-digit branch stops at the first
// digit smaller than the corresponding one in i64::MAX (the final digit is inclusive).
const KEY_PATTERN: &str = concat!(
    "^(pth|npth):([1-9][0-9]{0,17}|[1-8][0-9]{18}|9[01][0-9]{17}|92[01][0-9]{16}",
    "|922[0-2][0-9]{15}|9223[0-2][0-9]{14}|92233[0-6][0-9]{13}|922337[01][0-9]{12}",
    "|92233720[0-2][0-9]{10}|922337203[0-5][0-9]{9}|9223372036[0-7][0-9]{8}",
    "|92233720368[0-4][0-9]{7}|922337203685[0-3][0-9]{6}|9223372036854[0-6][0-9]{5}",
    "|92233720368547[0-6][0-9]{4}|922337203685477[0-4][0-9]{3}",
    "|9223372036854775[0-7][0-9]{2}|922337203685477580[0-7])(?![\\s\\S])",
);
const SYMBOL_PATTERN: &str = "^[A-Z][A-Z0-9]{0,2}(?![\\s\\S])";
const MAX_OVERRIDES: usize = 256;
const NM_PER_MM: f64 = 1_000_000.0;

/// A stable tool key uses plating and the written XNC diameter, not a file-local tool number.
fn key(plating: DrillPlating, diameter_nm: i64) -> String {
    let prefix = match plating {
        DrillPlating::Plated => "pth",
        DrillPlating::NonPlated => "npth",
    };
    format!("{prefix}:{diameter_nm}")
}

/// Limit one board's override payload and refuse unknown symbol spellings, including empty text.
pub(crate) fn validate(overrides: &Overrides) -> Result<(), String> {
    if overrides.len() > MAX_OVERRIDES {
        return Err(format!("Drill map symbols accept at most {MAX_OVERRIDES} overrides."));
    }
    for (tool, symbol) in overrides {
        let valid_tool = tool.split_once(':').is_some_and(|(p, d)| {
            matches!(p, "pth" | "npth") && !d.starts_with('0') && d.bytes().all(|b| b.is_ascii_digit()) && d.parse::<i64>().is_ok_and(|n| n > 0)
        });
        if !valid_tool {
            return Err(format!("Unknown drill map tool key {tool:?}; use pth:<diameter nm> or npth:<diameter nm>."));
        }
        let bytes = symbol.as_bytes();
        if !(1..=3).contains(&bytes.len()) || !bytes[0].is_ascii_uppercase() || !bytes.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
            return Err(format!("Unknown drill map symbol {symbol:?} for {tool}; use 1–3 uppercase letters or digits, starting with a letter."));
        }
    }
    Ok(())
}

pub(crate) fn override_schema() -> Value {
    json!({"type":"object", "maxProperties":MAX_OVERRIDES, "propertyNames":{"pattern":KEY_PATTERN},
        "additionalProperties":{"type":"string","pattern":SYMBOL_PATTERN}})
}

/// Parse a whole board-local symbol map. An empty object clears it.
pub(crate) fn parse(value: &Value) -> Result<Overrides, String> {
    let overrides = serde_json::from_value(value.clone()).map_err(|_| "Expected a drill map symbol object with string values.")?;
    validate(&overrides)?;
    Ok(overrides)
}

/// Legend offsets every export path accepts, in nanometres: -1 to 100 mm (positive is down).
pub(super) const OFFSET_RANGE_NM: std::ops::RangeInclusive<i64> = -1_000_000..=100_000_000;

/// Convert a bounded millimeter offset to the board coordinate grid (positive is down).
/// The bound applies before rounding, so an offset just outside it is refused.
pub(crate) fn offset_nm(value: &Value) -> Option<i64> {
    let nm = value.as_f64()? * NM_PER_MM;
    (*OFFSET_RANGE_NM.start() as f64..=*OFFSET_RANGE_NM.end() as f64).contains(&nm).then(|| nm.round() as i64)
}

impl Session {
    /// Replace one board's whole override map in one undo step; identical settings change nothing.
    pub(crate) fn set_drill_map_symbols(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let overrides = parse(&params["symbols"]).map_err(CommandError::InvalidParams)?;
        if project.board.drill_map_symbols == overrides {
            return Ok(());
        }
        let mut next = project.clone();
        Arc::make_mut(&mut next.board).drill_map_symbols = overrides;
        self.change(next)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Row {
    pub tool_key: String,
    pub symbol: String,
    pub finished_diameter: String,
    #[serde(skip)]
    finished: Option<crate::board::finished_hole::FinishedHole>,
    pub tolerance: Option<String>,
    pub plating: DrillPlating,
    pub method: Option<String>,
    pub span: [usize; 2],
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MapChart {
    pub rows: Vec<Row>,
    pub csv: String,
}

impl MapChart {
    /// Allocate explicit symbols first, then the remaining symbols by ascending finished size.
    /// Override collisions in the written span refuse the entire optional export.
    pub(super) fn new(chart: &DrillChart, span_end: usize, overrides: &Overrides) -> Result<Self, String> {
        let mut tools: Vec<_> = chart.rows.iter().collect();
        tools.sort_by_key(|row| (row.diameter_nm, matches!(row.plating, DrillPlating::NonPlated)));
        let mut used = BTreeMap::new();
        for tool in &tools {
            let kind = key(tool.plating, tool.diameter_nm);
            if let Some(symbol) = overrides.get(&kind) {
                if let Some(other) = used.get(symbol)
                    && other != &kind
                {
                    return Err(format!("Drill map symbol {symbol} is shared by {other} and {kind} in span 1–{span_end}."));
                }
                used.entry(symbol.clone()).or_insert(kind);
            }
        }
        let mut taken: BTreeSet<_> = used.into_keys().collect();
        let mut remaining_overrides = overrides.clone();
        let letters = b'A'..=b'Z';
        let mut defaults = letters
            .clone()
            .map(|a| char::from(a).to_string())
            .chain(letters.clone().flat_map(move |a| (0..100).map(move |number| format!("{}{number}", char::from(a)))));
        let mut rows = Vec::with_capacity(tools.len());
        let mut csv = String::from("symbol,finished_diameter,tolerance,plating,method,span,count\n");
        for tool in tools {
            let tool_key = key(tool.plating, tool.diameter_nm);
            let symbol = match remaining_overrides.remove(&tool_key) {
                Some(symbol) => symbol,
                None => defaults.find(|symbol| taken.insert(symbol.clone())).ok_or("Too many drill tools for unique map symbols.")?,
            };
            let finished_diameter = tool.size_mm.clone();
            let plating = tool.plating;
            let plating_text = match plating {
                DrillPlating::Plated => "plated",
                DrillPlating::NonPlated => "non_plated",
            };
            let count = tool.count;
            let finished = tool.finished_hole;
            let tolerance =
                finished.and_then(|hole| hole.tolerance).map(|t| format!("+{}/-{} mm", super::exact_mm(t.plus_nm), super::exact_mm(t.minus_nm)));
            let method = if tool.castellated {
                Some("castellated".to_owned())
            } else {
                finished.filter(|hole| hole.press_fit).map(|_| "press-fit".to_owned())
            };
            let _ = writeln!(
                csv,
                "{symbol},{finished_diameter},{},{plating_text},{},1-{span_end},{count}",
                tolerance.as_deref().unwrap_or_default(),
                method.as_deref().unwrap_or_default()
            );
            rows.push(Row { tool_key, symbol, finished_diameter, finished, tolerance, plating, method, span: [1, span_end], count });
        }
        Ok(Self { rows, csv })
    }

    /// Draw one legend for both plating kinds so their text never shares the same rows.
    pub(super) fn draw_legend(&self, gerber: &mut Gerber, anchor: Point, offset_nm: i64) {
        let lines = std::iter::once("SYMBOL  SIZE MM  PLATING  COUNT".to_owned()).chain(self.rows.iter().map(|row| {
            let plating = match row.plating {
                DrillPlating::Plated => "PTH",
                DrillPlating::NonPlated => "NPTH",
            };
            let mut line = format!("{}  {}  {plating}  {}", row.symbol, row.finished_diameter, row.count);
            if let Some(tolerance) = &row.tolerance {
                let _ = write!(line, "  {tolerance}");
            }
            if let Some(method) = &row.method {
                let _ = write!(line, "  {}", method.to_ascii_uppercase());
            }
            line
        }));
        for (index, line) in lines.enumerate() {
            let top = anchor.y_nm + 2_000_000 + offset_nm + index as i64 * 1_500_000;
            label(gerber, &line, anchor.x_nm, top, 1_000_000);
        }
    }

    /// Center compact lettering on the actual drill coordinates (whole nanometres in Gerber 4.6
    /// and XNC 6-decimal millimetres). Each glyph fits inside a circle of diameter at most half
    /// its hit's nearest-neighbor distance, including stroke ink.
    pub(super) fn mark_holes(&self, gerber: &mut Gerber, plated: &super::DrillHits, non_plated: &super::DrillHits) -> Result<(), String> {
        let symbols: BTreeMap<_, _> = self
            .rows
            .iter()
            .map(|row| ((row.tool_key.as_str(), row.finished, row.method.as_deref() == Some("castellated")), row.symbol.as_str()))
            .collect();
        let mut hits = Vec::new();
        for (plating, holes) in [(DrillPlating::Plated, plated), (DrillPlating::NonPlated, non_plated)] {
            for (diameter, points) in holes {
                let tool = key(plating, diameter.diameter_nm);
                let symbol = symbols.get(&(tool.as_str(), diameter.finished, diameter.castellated)).ok_or("Missing drill map chart tool")?;
                for &[a, b] in points {
                    let center = if a == b { a } else { Point { x_nm: a.x_nm + (b.x_nm - a.x_nm) / 2, y_nm: a.y_nm + (b.y_nm - a.y_nm) / 2 } };
                    let output = gerber.frame.to_output(center);
                    hits.push(([output.x_nm, output.y_nm], center, *symbol));
                }
            }
        }
        if hits.is_empty() {
            return Ok(());
        }
        if let [(_, center, symbol)] = hits.as_slice() {
            compact_symbol(gerber, symbol, *center, 600_000);
            return Ok(());
        }
        let count = u32::try_from(hits.len()).map_err(|_| "Too many drill hits for map symbols.")?;
        let mut builder = RTreeBuilder::<f64>::new(count);
        for &(at, _, _) in &hits {
            builder.add(at[0] as f64, at[1] as f64, at[0] as f64, at[1] as f64);
        }
        let index = builder.finish::<HilbertSort>();
        for (i, &(at, center, symbol)) in hits.iter().enumerate() {
            // The nearest entry is this hit; the other is the closest distinct hit, including ties.
            let neighbor = index.neighbors(at[0] as f64, at[1] as f64, Some(2), None).into_iter().map(|id| id as usize).find(|&id| id != i);
            let height = match neighbor {
                Some(other) if hits[other].0 == at => {
                    return Err(format!(
                        "Cannot draw separate symbols for coincident hits at X{} Y{} nm; export without the drill map or separate the hits.",
                        at[0], at[1]
                    ));
                }
                Some(other) => {
                    let second = hits[other].0;
                    (0.25 * (second[0] as f64 - at[0] as f64).hypot(second[1] as f64 - at[1] as f64)).floor().min(600_000.0) as i64
                }
                None => 600_000,
            };
            let columns = (3 * symbol.len() as i64 - 1).max(2);
            if height < columns {
                return Err(format!(
                    "Cannot draw separate symbols for hits too close together at X{} Y{} nm; export without the drill map or separate the hits.",
                    at[0], at[1]
                ));
            }
            compact_symbol(gerber, symbol, center, height);
        }
        Ok(())
    }
}

/// A fixed-stroke engineering alphabet: at most nine segments per character, no outlines.
/// Points are columns 0/1/2 and rows 0/1/2, encoded row-major. Space lifts the pen.
fn glyph(character: u8) -> &'static [u8] {
    match character {
        b'A' => b"630258 35",
        b'B' => b"06 0153 3576",
        b'C' => b"20368",
        b'D' => b"6301576",
        b'E' => b"20368 35",
        b'F' => b"6302 35",
        b'G' => b"2036854",
        b'H' => b"036 258 35",
        b'I' => b"02 147 68",
        b'J' => b"0258763",
        b'K' => b"036 2348",
        b'L' => b"0368",
        b'M' => b"60428",
        b'N' => b"6082",
        b'O' => b"0258630",
        b'P' => b"6301253",
        b'Q' => b"0258630 48",
        b'R' => b"6301253 48",
        b'S' => b"213576",
        b'T' => b"02 147",
        b'U' => b"036852",
        b'V' => b"072",
        b'W' => b"06482",
        b'X' => b"08 26",
        b'Y' => b"042 47",
        b'Z' => b"0268",
        b'0' => b"0258630 26",
        b'1' => b"317 68",
        b'2' => b"025368",
        b'3' => b"02586 45",
        b'4' => b"035 258",
        b'5' => b"203586",
        b'6' => b"2036853",
        b'7' => b"027",
        b'8' => b"0258630 35",
        b'9' => b"853025",
        _ => b"", // Only validated symbols and built-in defaults reach the plotter.
    }
}

/// Fit all one to three glyphs inside a square centered on the hit. Integer
/// spacing keeps adjacent paths distinct even at small drill spacings.
fn compact_symbol(gerber: &mut Gerber, symbol: &str, center: Point, height: i64) {
    let columns = (3 * symbol.len() as i64 - 1).max(2);
    let cell = height / columns;
    let width = columns * cell;
    for (column, character) in symbol.bytes().enumerate() {
        for line in glyph(character).split(|c| *c == b' ') {
            let mut points = [center; 10];
            for (point, digit) in points.iter_mut().zip(line) {
                let index = i64::from(digit - b'0');
                *point = Point { x_nm: center.x_nm - width / 2 + (3 * column as i64 + index % 3) * cell, y_nm: center.y_nm + (index / 3 - 1) * cell };
            }
            gerber.stroke(&points[..line.len()], (cell / 5).max(1), None);
        }
    }
}

/// Left-align generated lettering. Gerber D01 strokes preserve the distinction from D03 hits.
fn label(gerber: &mut Gerber, text: &str, left: i64, top: i64, height: i64) {
    let style =
        silkscreen::Settings { text_height_nm: height, stroke_width_nm: height / 8, pad_clearance_nm: 0, text_readability: Default::default() };
    let mut paths = silkscreen::lettering(text, top, style);
    if let Some(min_x) = paths.iter().flatten().map(|p| p.x_nm).min() {
        for path in paths.iter_mut().filter(|path| path.len() >= 2) {
            for p in path.iter_mut() {
                p.x_nm += left - min_x;
            }
            gerber.stroke(path, style.stroke_width_nm, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::glyph;
    use std::collections::BTreeSet;

    /// Split every 3x3 glyph stroke into atomic grid-unit undirected edges so collinear
    /// subdivisions cannot disguise identical plotted ink.
    fn canonical_edges(spec: &[u8]) -> BTreeSet<(u8, u8)> {
        let mut edges = BTreeSet::new();
        for stroke in spec.split(|byte| *byte == b' ') {
            for pair in stroke.windows(2) {
                let a = pair[0] - b'0';
                let b = pair[1] - b'0';
                let (ax, ay) = (a % 3, a / 3);
                let (bx, by) = (b % 3, b / 3);
                if ax.abs_diff(bx).is_multiple_of(2) && ay.abs_diff(by).is_multiple_of(2) {
                    let mid = ((ay + by) / 2) * 3 + (ax + bx) / 2;
                    edges.insert((a.min(mid), a.max(mid)));
                    edges.insert((mid.min(b), mid.max(b)));
                } else {
                    edges.insert((a.min(b), a.max(b)));
                }
            }
        }
        edges
    }

    /// Every automatic or user-overridden drill symbol uses valid 3x3 strokes within the compact budget,
    /// and all 36 characters plot distinct canonical edge geometries.
    #[test]
    fn compact_glyph_table_uses_valid_bounded_strokes_and_symmetric_d() {
        let mut geometries = BTreeSet::new();
        for character in (b'A'..=b'Z').chain(b'0'..=b'9') {
            let spec = glyph(character);
            let label = char::from(character);
            assert!(!spec.is_empty(), "glyph {label} must define at least one stroke");
            let mut segments = 0usize;
            let mut cols = 0u8;
            let mut rows = 0u8;
            for stroke in spec.split(|byte| *byte == b' ') {
                assert!((2..=10).contains(&stroke.len()), "glyph {label} stroke length {} out of 2..=10", stroke.len());
                for &vertex in stroke {
                    assert!((b'0'..=b'8').contains(&vertex), "glyph {label} has out-of-range vertex {vertex}");
                    let index = vertex - b'0';
                    cols |= 1 << (index % 3);
                    rows |= 1 << (index / 3);
                }
                assert!(stroke.windows(2).all(|pair| pair[0] != pair[1]), "glyph {label} has a zero-length segment");
                segments += stroke.len() - 1;
            }
            assert!((1..=9).contains(&segments), "glyph {label} uses {segments} segments, exceeding the 9-segment budget");
            assert!(cols.count_ones() >= 2 && rows.count_ones() >= 2, "glyph {label} must span at least two columns and rows");
            assert!(geometries.insert(canonical_edges(spec)), "glyph {label} shares identical plotted edges with another character");
        }
        assert_eq!(geometries.len(), 36);
        assert_ne!(canonical_edges(glyph(b'S')), canonical_edges(glyph(b'5')));
        assert_eq!(glyph(b'D'), b"6301576");
        assert!(!glyph(b'D').contains(&b'4'), "D contour must close 5->7 without cutting inward through center 4");
        assert!(glyph(b'?').is_empty());
    }
}
