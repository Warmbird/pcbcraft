//! Test-only reader for the drill files written here: the XNC subset of IPC-NC-349 (Ucamco XNC
//! Format Specification rev. 2021.11) as these files use it, plus the forms they also contain:
//! the `FMAT,2` and `G90` lines and one-digit tool numbers in tool declarations. It reads files
//! back independently of the writer. It is not a full XNC parser: it does not check where the
//! header places `METRIC` or whether it repeats, and it refuses comments in the body, which XNC
//! allows. It also fails on any other command outside the subset, on a rout command outside rout
//! mode and on a drill hit outside drill mode.
use std::collections::BTreeMap;

/// Every hole object of one file, with diameters and coordinates in integer micrometres.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Drill {
    /// Declared tool diameters by tool number.
    pub tools: BTreeMap<u32, i64>,
    /// Drill hits as (tool diameter, point).
    pub hits: Vec<(i64, [i64; 2])>,
    /// Linear rout segments as (tool diameter, [start, end]).
    pub routs: Vec<(i64, [[i64; 2]; 2])>,
}

/// Read a metric value with exactly three decimals, as the writer emits, in micrometres.
fn micrometres(text: &str) -> i64 {
    let (whole, fraction) = text.split_once('.').unwrap_or_else(|| panic!("no decimal point in {text}"));
    assert_eq!(fraction.len(), 3, "{text}");
    let magnitude = whole.trim_start_matches('-').parse::<i64>().unwrap() * 1_000 + fraction.parse::<i64>().unwrap();
    if whole.starts_with('-') { -magnitude } else { magnitude }
}

/// Read `X<x>Y<y>` with nothing after it.
fn point(text: &str) -> [i64; 2] {
    let (x, y) = text.strip_prefix('X').and_then(|rest| rest.split_once('Y')).unwrap_or_else(|| panic!("coordinate {text}"));
    [micrometres(x), micrometres(y)]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Unset,
    Drill,
    Rout,
}

/// Parse a complete file: header, body and a final `M30`.
pub(crate) fn parse(text: &str) -> Drill {
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("M48"), "start of header");
    let mut drill = Drill::default();
    let mut metric = false;
    for line in lines.by_ref() {
        match line {
            "%" => break,
            "METRIC" => metric = true,
            "FMAT,2" => {}
            _ if line.starts_with(';') => {}
            _ => {
                let (tool, diameter) = line.strip_prefix('T').and_then(|rest| rest.split_once('C')).unwrap_or_else(|| panic!("header {line}"));
                assert!(drill.tools.insert(tool.parse().unwrap(), micrometres(diameter)).is_none(), "tool declared twice: {line}");
            }
        }
    }
    assert!(metric, "set unit");
    let (mut mode, mut tool, mut current, mut down, mut ended) = (Mode::Unset, None, None, false, false);
    for line in lines {
        assert!(!ended, "data after M30: {line}");
        let diameter = |tool: Option<u32>| drill.tools[&tool.expect("a selected tool")];
        match line {
            "G90" => assert_eq!(mode, Mode::Unset),
            "G05" => {
                assert!(!down, "G05 with the tool down");
                mode = Mode::Drill;
            }
            "M15" => {
                assert!(mode == Mode::Rout && !down && current.is_some(), "M15 outside a rout start");
                down = true;
            }
            "M16" => {
                assert!(down, "M16 with the tool up");
                down = false;
            }
            "M30" => {
                assert!(!down, "M30 with the tool down");
                ended = true;
            }
            _ if line.starts_with('T') => {
                assert!(!down, "tool change with the tool down");
                let number = line[1..].parse().unwrap();
                assert!(drill.tools.contains_key(&number), "undeclared {line}");
                tool = Some(number);
            }
            _ if line.starts_with("G00") => {
                assert!(!down, "G00 with the tool down");
                mode = Mode::Rout;
                current = Some(point(&line[3..]));
            }
            _ if line.starts_with("G01") => {
                assert!(mode == Mode::Rout && down, "G01 with the tool up");
                let end = point(&line[3..]);
                drill.routs.push((diameter(tool), [current.unwrap(), end]));
                current = Some(end);
            }
            _ if line.starts_with('X') => {
                assert_eq!(mode, Mode::Drill, "drill hit outside drill mode: {line}");
                drill.hits.push((diameter(tool), point(line)));
            }
            _ => panic!("command outside the subset: {line}"),
        }
    }
    assert!(ended, "end of file");
    drill
}
