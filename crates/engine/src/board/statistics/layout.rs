//! Assembly and routing detail from the same snapshot as the quote figures.
use super::{BoardView, Figure, Quantity, Row};
use crate::board::{
    class_rules::NetRules,
    definition::{FootprintDefinition, GraphicPurpose},
    fill::Fill,
    setup::via_types::{Kind, kind_for_indices},
    test_points::{Flags, Sides},
    track::copper_stack,
    update::TerminalKey,
    user_artwork::{Artwork, LayerRef, LocalSide, TechnicalPurpose},
};
use crate::library_graphics::Graphic;
use pcbcraft_geometry::planar::Regions;
use serde::Serialize;
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Layout {
    pub front_density: Density,
    pub back_density: Density,
    pub vias_by_span: Figure<Vec<ViaPair>>,
    pub unrouted_by_class: Figure<Vec<Unrouted>>,
}

/// A missing outline does not hide the count, or an otherwise measurable part area.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Density {
    pub parts: usize,
    pub part_area_nm2: Figure<f64>,
    pub board_percent: Figure<f64>,
    pub test_points: usize,
}

/// Copper ordinals are one-based from the front, not indices into the layer catalog.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ViaPair {
    pub first: usize,
    pub last: usize,
    pub first_layer: Uuid,
    pub last_layer: Uuid,
    pub kind: Kind,
    pub count: usize,
}

/// A class and the effective width routing would choose for this net. Unclassified
/// connections use the board preference and have no class ID or name.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Unrouted {
    pub class: Option<Uuid>,
    pub class_name: Option<String>,
    pub track_width_nm: Figure<i64>,
    pub count: usize,
    pub connections: Vec<Connection>,
}

/// Accepted net index and logical terminals as in an Unconnected design finding.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Connection {
    pub net: usize,
    pub name: Option<String>,
    pub terminals: [TerminalKey; 2],
    pub pads: [String; 2],
}

impl Connection {
    pub(super) fn label(&self) -> String {
        let [a, b] = &self.terminals;
        let name = self.name.as_deref().unwrap_or("unnamed");
        format!("Net {} ({name}): component-{}:{} ↔ component-{}:{}", self.net, a.component, a.terminal, b.component, b.terminal)
    }
}

/// Measure in local coordinates so flipping or rotating a placement never changes
/// its area. Overlapping contours of one part (e.g. height bands) count only once.
fn part_area(definition: &FootprintDefinition) -> Result<f64, String> {
    let purpose = if definition.has_courtyard() { GraphicPurpose::Courtyard } else { GraphicPurpose::Fabrication };
    let rectangles = definition.graphics.iter().filter(|g| g.purpose == purpose);
    let artwork = definition.artwork.iter().filter(|g| g.purpose == purpose).map(|g| &g.graphic);
    let body = definition.layer_artwork.iter().filter_map(|item| match item {
        Artwork::Shape { layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Mounting }, shape }
            if purpose == GraphicPurpose::Fabrication =>
        {
            Some(shape)
        }
        _ => None,
    });
    let mut shapes = artwork.chain(body).filter(|graphic| graphic.closed()).peekable();
    if purpose == GraphicPurpose::Courtyard && definition.artwork.iter().any(|g| g.purpose == purpose && !g.graphic.closed()) {
        return Err("courtyard contains an open path".into());
    }
    // Most parts have a single rectangle. Keep its authored dimensions, including odd nanometres.
    let mut rects = rectangles.clone();
    if let Some(rect) = rects.next()
        && rects.next().is_none()
        && shapes.peek().is_none()
    {
        return Ok(rect.width_nm as f64 * rect.height_nm as f64);
    }
    let mut regions = Vec::new();
    for rect in rectangles {
        let (left, top) = (-rect.width_nm / 2, -rect.height_nm / 2);
        let (right, bottom) = (left + rect.width_nm, top + rect.height_nm);
        let points = [(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x, y)| {
            let (x, y) = crate::board::rotate(x, y, rect.rotation);
            [rect.center.x_nm + x, rect.center.y_nm + y]
        });
        regions.push(Regions::polygon(&points).map_err(|e| e.to_string())?);
    }
    for shape in shapes {
        regions.push(outline_region(shape)?);
    }
    let region = match regions.as_slice() {
        [] => return Err("no closed courtyard or fabrication body outline".into()),
        [only] => only,
        _ => &Regions::union_all(&regions).map_err(|e| e.to_string())?,
    };
    region.area().map(|area| area.value_nm2).map_err(|e| e.to_string())
}

fn outline_region(shape: &Graphic) -> Result<Regions, String> {
    if let Some(circle) = shape.curve() {
        return Regions::circle([circle.center.x_nm, circle.center.y_nm], 2 * circle.radius_nm).map_err(|e| e.to_string());
    }
    let mut points = shape.paths().into_iter().next().ok_or("empty outline")?;
    if points.first() == points.last() {
        points.pop();
    }
    if !crate::board::geometry::polygon::simple(&points) {
        return Err("outline is degenerate or self-intersecting".into());
    }
    Regions::polygon(&points.iter().map(|p| [p.x_nm, p.y_nm]).collect::<Vec<_>>()).map_err(|e| e.to_string())
}

fn densities(view: BoardView<'_>, board: &Figure<f64>) -> [Density; 2] {
    let mut counts = [0; 2];
    let mut totals = [Ok(0.), Ok(0.)];
    let mut tests = [0; 2];
    let mut mark = |flags: Flags| {
        for (index, face) in [Sides::Top, Sides::Bottom].into_iter().enumerate() {
            if [flags.assembly, flags.fabrication].into_iter().flatten().any(|side| side == face || side == Sides::Both) {
                tests[index] += 1;
            }
        }
    };
    for via in view.vias() {
        mark(via.test_points);
    }
    let source = &view.project().board;
    let mut areas = BTreeMap::new();
    for part in source.footprints() {
        part.test_points.values().copied().for_each(&mut mark);
        let index = usize::from(part.bottom);
        counts[index] += 1;
        if let Ok(total) = &mut totals[index] {
            let area = source.definition_for(part).ok_or_else(|| "no footprint outline".to_owned()).and_then(|definition| {
                let key = (&definition.library, &definition.id, definition.revision);
                areas.entry(key).or_insert_with(|| part_area(definition)).clone()
            });
            match area {
                Ok(value) => *total += value,
                Err(reason) => totals[index] = Err(format!("footprint-{}: {reason}", part.id)),
            }
        }
    }
    std::array::from_fn(|index| {
        let area = totals[index].clone();
        let percent = area.clone().and_then(|area| match board.value {
            Some(value) if value > 0. => Ok(100. * area / value),
            _ => Err(board.unavailable.clone().unwrap_or_else(|| "The board has no positive material area.".into())),
        });
        Density {
            parts: counts[index],
            part_area_nm2: Figure::from_result(area.map(Some)),
            board_percent: Figure::from_result(percent.map(Some)),
            test_points: tests[index],
        }
    })
}

fn via_pairs(view: BoardView<'_>) -> Result<Vec<ViaPair>, String> {
    let stack = copper_stack(view.project());
    let positions: BTreeMap<_, _> = stack.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let mut pairs = BTreeMap::new();
    for via in view.vias() {
        let invalid = || format!("Via {} has no valid copper span.", via.id);
        let (start, end) = match &via.span {
            None if stack.len() >= 2 => (0, stack.len() - 1),
            Some(span) => (*positions.get(&span.start()).ok_or_else(invalid)?, *positions.get(&span.end()).ok_or_else(invalid)?),
            None => return Err(invalid()),
        };
        if start >= end {
            return Err(invalid());
        }
        *pairs.entry((start, end)).or_insert(0) += 1;
    }
    Ok(pairs
        .into_iter()
        .map(|((start, end), count)| ViaPair {
            first: start + 1,
            last: end + 1,
            first_layer: stack[start],
            last_layer: stack[end],
            kind: kind_for_indices(start, end, stack.len()),
            count,
        })
        .collect())
}

/// Match DRC's empty-board exception, and never turn an unavailable ratsnest into zero opens.
fn unrouted(view: BoardView<'_>, fill: Option<&Fill>) -> Result<Vec<Unrouted>, String> {
    let project = view.project();
    if project.board.footprints().is_empty() {
        return Ok(Vec::new());
    }
    let lines = view.ratsnest_for_check(fill.map(|fill| &fill.copper))?.lines;
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    let rules = view.effective_rules();
    let default = rules.values.preferred_track_width_nm;
    let policies = NetRules::new(view, rules).map_err(|e| e.to_string())?;
    let mut nets = BTreeMap::<usize, Vec<Connection>>::new();
    for line in lines {
        let terminal =
            |end: &crate::board::ratsnest::Endpoint| TerminalKey { component: end.terminal.component, terminal: end.terminal.terminal.clone() };
        let pad = |end: &crate::board::ratsnest::Endpoint| format!("{}:{}", end.footprint, end.pad.number.as_str());
        nets.entry(line.net).or_default().push(Connection {
            net: line.net,
            name: None,
            terminals: [terminal(&line.from), terminal(&line.to)],
            pads: [pad(&line.from), pad(&line.to)],
        });
    }
    let mut groups = BTreeMap::<_, Vec<Connection>>::new();
    for (net, mut connections) in nets {
        let name = project.board.baseline.as_ref().and_then(|baseline| baseline.net_name(net));
        for connection in &mut connections {
            connection.name.clone_from(&name);
        }
        let policy = policies.as_ref().map(|rules| rules.resolve(project, &[net])).transpose().map_err(|e| e.to_string())?.flatten();
        let width = policy.as_ref().map_or(Ok(default), |p| p.track_width(None).map_err(|e| e.to_string()));
        let classes = policy.as_ref().map_or(&[][..], |p| p.resolution.classes.as_slice());
        if classes.is_empty() {
            groups.entry((None, width)).or_default().extend(connections);
        } else {
            for &id in classes {
                let class = view.net_class_name(id).ok_or_else(|| format!("Missing net class {id}."))?;
                groups.entry((Some((class, id)), width.clone())).or_default().extend_from_slice(&connections);
            }
        }
    }
    Ok(groups
        .into_iter()
        .map(|((class, width), connections)| Unrouted {
            class: class.map(|(_, id)| id),
            class_name: class.map(|(name, _)| name.to_owned()),
            track_width_nm: Figure::from_result(width.map(Some)),
            count: connections.len(),
            connections,
        })
        .collect())
}

impl Layout {
    pub(super) fn derive(view: BoardView<'_>, board: &Figure<f64>, connectivity: Result<Option<&Fill>, String>) -> Self {
        let [front_density, back_density] = densities(view, board);
        Self {
            front_density,
            back_density,
            vias_by_span: Figure::from_result(via_pairs(view).map(Some)),
            unrouted_by_class: Figure::from_result(connectivity.and_then(|fill| unrouted(view, fill)).map(Some)),
        }
    }

    pub(super) fn append_rows(&self, rows: &mut Vec<Row>) {
        let mut add = |key, section, label, quantity, items| rows.push(Row { key, section, label, quantity, items, hole_nm: None, at: None });
        for (side, density) in [("Front", &self.front_density), ("Back", &self.back_density)] {
            let figure = |v: &Figure<f64>, unit: fn(f64) -> Quantity| v.value.map_or_else(|| missing(v), unit);
            for (key, label, quantity) in [
                ("parts", "parts", Quantity::Count(density.parts)),
                ("part_area", "part area", figure(&density.part_area_nm2, Quantity::AreaNm2)),
                ("density", "assembly density", figure(&density.board_percent, Quantity::Percent)),
                ("test_points", "test points", Quantity::Count(density.test_points)),
            ] {
                add(format!("{}_{key}", side.to_lowercase()), "Assembly density", format!("{side} {label}"), quantity, Vec::new());
            }
        }
        match self.vias_by_span.value.as_deref() {
            Some([]) => add("via_spans".into(), "Vias by span", "Via spans".into(), Quantity::Count(0), Vec::new()),
            Some(pairs) => {
                for pair in pairs {
                    let (first, last) = (pair.first, pair.last);
                    let kind = match pair.kind {
                        Kind::Through => "Through",
                        Kind::Blind => "Blind",
                        Kind::Buried => "Buried",
                    };
                    add(
                        format!("vias_{first}_{last}"),
                        "Vias by span",
                        format!("{kind} vias L{first}–L{last}"),
                        Quantity::Count(pair.count),
                        Vec::new(),
                    );
                }
            }
            None => add("via_spans".into(), "Vias by span", "Via spans".into(), missing(&self.vias_by_span), Vec::new()),
        }
        match self.unrouted_by_class.value.as_deref() {
            Some([]) => add("unrouted".into(), "Unrouted", "Unrouted connections".into(), Quantity::Count(0), Vec::new()),
            Some(groups) => {
                for (index, group) in groups.iter().enumerate() {
                    // Class names are not unique, and even "Unclassified" is a legal name.
                    let class = group.class_name.as_deref().unwrap_or("Unclassified");
                    let identity = group.class.map_or_else(String::new, |id| format!(" [{id}]"));
                    let width = match group.track_width_nm.value {
                        Some(nm) => format!("{} mm", crate::board::fabrication::mm(nm, 6)),
                        None => format!("width unavailable: {}", group.track_width_nm.unavailable.as_deref().unwrap_or_default()),
                    };
                    add(
                        format!("unrouted_{index}"),
                        "Unrouted",
                        format!("Unrouted: {class} at {width}{identity}"),
                        Quantity::Count(group.count),
                        group.connections.iter().map(Connection::label).collect(),
                    );
                }
            }
            None => add("unrouted".into(), "Unrouted", "Unrouted connections".into(), missing(&self.unrouted_by_class), Vec::new()),
        }
    }
}

fn missing<T>(figure: &Figure<T>) -> Quantity {
    figure.unavailable.as_ref().map_or(Quantity::None, |reason| Quantity::Unavailable(reason.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn courtyard_union_then_body_only_when_courtyard_absent() {
        let mut part = (*crate::board::definition::basic_components("resistor-0402").unwrap()).clone();
        let mut second = part.graphics.iter().find(|g| g.purpose == GraphicPurpose::Courtyard).unwrap().clone();
        second.center.x_nm += 1_000_000;
        part.graphics.push(second);
        assert!((part_area(&part).unwrap() - 3.15e12 * 1.1).abs() < 1.);
        part.graphics.retain(|g| g.purpose == GraphicPurpose::Fabrication);
        assert_eq!(part_area(&part), Ok(500_000_000_000.));
        part.graphics.clear();
        assert!(part_area(&part).is_err());
    }
}
