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
fn micrometres(text: &str) -> Result<i64, String> {
    let Some((whole, fraction)) = text.split_once('.') else {
        return Err(format!("no decimal point in {text}"));
    };
    if fraction.len() != 3 {
        return Err(format!("expected three decimals in {text}"));
    }
    let whole_val = whole.trim_start_matches('-').parse::<i64>().map_err(|_| format!("invalid number {text}"))?;
    let frac_val = fraction.parse::<i64>().map_err(|_| format!("invalid fraction {text}"))?;
    let magnitude = whole_val * 1_000 + frac_val;
    Ok(if whole.starts_with('-') { -magnitude } else { magnitude })
}

/// Read `X<x>Y<y>` with nothing after it.
fn point(text: &str) -> Result<[i64; 2], String> {
    let Some((x, y)) = text.strip_prefix('X').and_then(|rest| rest.split_once('Y')) else {
        return Err(format!("coordinate {text}"));
    };
    Ok([micrometres(x)?, micrometres(y)?])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Unset,
    Drill,
    Rout,
}

/// Parse a complete file: header, body and a final `M30`, returning an error on invalid input.
pub(crate) fn try_parse(text: &str) -> Result<Drill, String> {
    let mut lines = text.lines();
    if lines.next() != Some("M48") {
        return Err("start of header".to_owned());
    }
    let mut drill = Drill::default();
    let mut metric = false;
    for line in lines.by_ref() {
        match line {
            "%" => break,
            "METRIC" => metric = true,
            "FMAT,2" => {}
            _ if line.starts_with(';') => {}
            _ => {
                let Some((tool, diameter)) = line.strip_prefix('T').and_then(|rest| rest.split_once('C')) else {
                    return Err(format!("header {line}"));
                };
                let number = tool.parse().map_err(|_| format!("tool number {line}"))?;
                if drill.tools.insert(number, micrometres(diameter)?).is_some() {
                    return Err(format!("tool declared twice: {line}"));
                }
            }
        }
    }
    if !metric {
        return Err("set unit".to_owned());
    }
    let (mut mode, mut tool, mut current, mut down, mut ended) = (Mode::Unset, None, None, false, false);
    for line in lines {
        if ended {
            return Err(format!("data after M30: {line}"));
        }
        let diameter = |tool: Option<u32>| -> Result<i64, String> {
            let number = tool.ok_or_else(|| "a selected tool".to_owned())?;
            drill.tools.get(&number).copied().ok_or_else(|| format!("undeclared tool T{number}"))
        };
        match line {
            "G90" => {
                if mode != Mode::Unset {
                    return Err(format!("G90 after mode set: {mode:?}"));
                }
            }
            "G05" => {
                if down {
                    return Err("G05 with the tool down".to_owned());
                }
                mode = Mode::Drill;
            }
            "M15" => {
                if mode != Mode::Rout || down || current.is_none() {
                    return Err("M15 outside a rout start".to_owned());
                }
                down = true;
            }
            "M16" => {
                if !down {
                    return Err("M16 with the tool up".to_owned());
                }
                down = false;
            }
            "M30" => {
                if down {
                    return Err("M30 with the tool down".to_owned());
                }
                ended = true;
            }
            _ if line.starts_with('T') => {
                if down {
                    return Err("tool change with the tool down".to_owned());
                }
                let number = line[1..].parse().map_err(|_| format!("tool number {line}"))?;
                if !drill.tools.contains_key(&number) {
                    return Err(format!("undeclared {line}"));
                }
                tool = Some(number);
            }
            _ if line.starts_with("G00") => {
                if down {
                    return Err("G00 with the tool down".to_owned());
                }
                mode = Mode::Rout;
                current = Some(point(&line[3..])?);
            }
            _ if line.starts_with("G01") => {
                if mode != Mode::Rout || !down {
                    return Err("G01 with the tool up".to_owned());
                }
                let start = current.ok_or_else(|| "G01 without a start point".to_owned())?;
                let end = point(&line[3..])?;
                drill.routs.push((diameter(tool)?, [start, end]));
                current = Some(end);
            }
            _ if line.starts_with('X') => {
                if mode != Mode::Drill {
                    return Err(format!("drill hit outside drill mode: {line}"));
                }
                drill.hits.push((diameter(tool)?, point(line)?));
            }
            _ => return Err(format!("command outside the subset: {line}")),
        }
    }
    if !ended {
        return Err("end of file".to_owned());
    }
    Ok(drill)
}

/// Parse a complete file: header, body and a final `M30`.
pub(crate) fn parse(text: &str) -> Drill {
    try_parse(text).unwrap_or_else(|error| panic!("{error}"))
}
