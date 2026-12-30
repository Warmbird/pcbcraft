//! The optional minimum plane web, shared by the synchronous checker and the resumable job.
//!
//! A reference plane is a zone whose net is the plane default of its copper layer. Each via,
//! hole or pad of another net that passes through it leaves an opening in the poured copper.
//! Two openings closer than the rule leave a strip of copper (a web) too narrow to carry the
//! return current that crosses it, and a row of them cuts the plane like a perforated sheet.
//!
//! The openings are the holes of the plane's current fill, as poured, so clearances that
//! overlap are already one opening and leave no web. Openings that touch are one opening too.
//! A candidate whose open witness segment leaves the island's poured copper (for example, by
//! crossing another opening or an outline notch), or whose middle lies inside a thermal relief
//! of the plane's own net (where the narrow copper is the relief's intended spokes), is not
//! reported. Candidates come from a per-island bounds index, never an all-pairs scan.
use super::{Findings, Kind, Point, Violation, mask::TOUCH_NM, mm};
use crate::board::{
    clearance::{BoardGeometry, index::Tree},
    fill::{Fill, thermal_envelopes},
    rules::Planes,
    view::BoardView,
};
use pcbcraft_geometry::planar::Regions;
use std::{sync::Arc, vec::IntoIter};
use uuid::Uuid;

/// One filled reference plane: a zone's fill on one layer whose net is that layer's plane
/// default.
struct Plane {
    /// Position of the fill in [`Fill::zones`].
    fill: usize,
    zone: Uuid,
    layer: Uuid,
    /// Display name of the layer, for messages.
    name: String,
    /// Offset contours of the zone's own thermal reliefs on this layer.
    reliefs: Vec<Regions>,
}

/// The openings of the island being inspected, as material, with their bounds index.
struct Openings {
    holes: Vec<Regions>,
    tree: Tree,
    /// Opening being inspected; earlier openings are finished.
    next: usize,
    /// Candidates of opening `next` still to measure.
    candidates: Option<IntoIter<usize>>,
}

/// A resumable plane web pass. Each step spends a bounded number of work units on reading an
/// island's openings, candidate queries, pair measurements and findings; with the rule unset
/// it finishes on its first step with no findings.
///
/// Planes are inspected in fill order, their islands in order and each island's openings one
/// at a time against the openings after them. Findings are pushed as they are found, so
/// retained detail does not grow with the number of findings.
pub(super) struct PerforationCheck {
    /// The minimum web in nanometres; `None` checks nothing.
    limit: Option<f64>,
    fill: Option<Arc<Fill>>,
    planes: Vec<Plane>,
    /// Planes that could not be checked, still to report.
    incomplete: IntoIter<Violation>,
    /// Plane and island being inspected; earlier ones are finished.
    plane: usize,
    island: usize,
    openings: Option<Openings>,
}

impl PerforationCheck {
    /// Find the reference planes of the board in `fill`, the fill this check uses. A plane
    /// zone without a current fill on its layer, or whose thermal reliefs cannot be resolved,
    /// is reported as unchecked. With the rule unset nothing is kept.
    pub(super) fn new(view: BoardView<'_>, geometry: &BoardGeometry, fill: Option<&Arc<Fill>>, rules: &Planes) -> Self {
        let limit = rules.min_plane_web_nm.map(|limit| limit as f64);
        let mut check = Self { limit, fill: None, planes: Vec::new(), incomplete: Vec::new().into_iter(), plane: 0, island: 0, openings: None };
        if limit.is_none() {
            return check;
        }
        let intent = view.reference_intent();
        let layer_name = |layer: Uuid| view.layers().into_iter().find(|l| l.id == layer).map_or_else(|| layer.to_string(), |l| l.name);
        let mut incomplete = Vec::new();
        let mut planes = Vec::new();
        for zone in view.zones() {
            let is_plane = |layer: Uuid| intent.plane_defaults().iter().any(|default| default.layer == layer && default.net == zone.net);
            for &layer in zone.layers.iter().filter(|&&layer| is_plane(layer)) {
                let at = zone.points.first().copied().unwrap_or(Point { x_nm: 0, y_nm: 0 });
                if zone.options.hatch.is_some() {
                    incomplete.push(unavailable(&layer_name(layer), "the plane is hatched; plane web checks only solid planes", at, zone.id));
                    continue;
                }
                let filled = fill.and_then(|fill| fill.zones.iter().position(|filled| filled.id == zone.id && filled.layer == layer));
                match filled {
                    Some(index) => planes.push(Plane { fill: index, zone: zone.id, layer, name: layer_name(layer), reliefs: Vec::new() }),
                    None => incomplete.push(unavailable(&layer_name(layer), "the plane has no current fill; pour copper to check it", at, zone.id)),
                }
            }
        }
        let entries: Vec<_> = planes.iter().map(|plane| (plane.zone, plane.layer)).collect();
        match thermal_envelopes(view, geometry, &entries) {
            Ok(reliefs) => {
                for (plane, reliefs) in planes.iter_mut().zip(reliefs) {
                    plane.reliefs = reliefs;
                }
            }
            Err(reason) => {
                for plane in planes.drain(..) {
                    let at = view.zones().iter().find(|zone| zone.id == plane.zone).and_then(|zone| zone.points.first().copied());
                    let reason = format!("its thermal reliefs could not be resolved: {reason}");
                    incomplete.push(unavailable(&plane.name, &reason, at.unwrap_or(Point { x_nm: 0, y_nm: 0 }), plane.zone));
                }
            }
        }
        planes.sort_by_key(|plane| plane.fill);
        check.fill = fill.filter(|_| !planes.is_empty()).cloned();
        check.planes = planes;
        check.incomplete = incomplete.into_iter();
        check
    }

    /// Islands this pass inspects, for progress reporting.
    pub(super) fn len(&self) -> usize {
        self.fill.as_ref().map_or(0, |fill| self.planes.iter().map(|plane| fill.zones[plane.fill].islands.len()).sum())
    }

    /// Islands already inspected, for progress reporting.
    pub(super) fn done(&self) -> usize {
        let Some(fill) = &self.fill else { return 0 };
        let earlier: usize = self.planes.iter().take(self.plane).map(|plane| fill.zones[plane.fill].islands.len()).sum();
        earlier + if self.plane < self.planes.len() { self.island } else { 0 }
    }

    /// Spend up to `budget` work units, returning true once every plane has been inspected
    /// and every finding pushed. Reading an island's openings, a candidate query, a
    /// measurement and a finding each cost one unit; unfinished work carries over between
    /// steps. Findings are one `plane_perforation` per pair of openings whose web is narrower
    /// than the rule, and one `plane_perforation_unavailable` per plane without a current fill
    /// and per island or pair that could not be measured, in an order that does not depend on
    /// the budget. A zero budget does no work.
    pub(super) fn step(&mut self, budget: usize, found: &mut Findings) -> bool {
        let Some(limit) = self.limit else { return true };
        for _ in 0..budget {
            if let Some(finding) = self.incomplete.next() {
                found.push(finding);
                continue;
            }
            let Some(fill) = self.fill.clone() else { return true };
            let Some(plane) = self.planes.get(self.plane) else { return true };
            let islands = &fill.zones[plane.fill].islands;
            let Some(island) = islands.get(self.island) else {
                (self.plane, self.island) = (self.plane + 1, 0);
                continue;
            };
            if self.openings.is_none() {
                match island_openings(&island.region) {
                    Ok(openings) => self.openings = Some(openings),
                    Err(reason) => {
                        let at = island.region.bounds_nm().map_or(Point { x_nm: 0, y_nm: 0 }, center);
                        found.push(unavailable(&plane.name, &format!("its openings could not be read: {reason}"), at, plane.zone));
                        self.island += 1;
                    }
                }
                continue;
            }
            let Some(openings) = self.openings.as_mut() else { continue };
            if let Some(candidates) = &mut openings.candidates {
                match candidates.next() {
                    Some(other) if other > openings.next => {
                        if let Some(finding) = measure(plane, &island.region, &openings.holes, [openings.next, other], limit) {
                            found.push(finding);
                        }
                    }
                    Some(_) => {}
                    None => {
                        openings.candidates = None;
                        openings.next += 1;
                    }
                }
                continue;
            }
            match openings.holes.get(openings.next).and_then(Regions::bounds_nm) {
                Some(bounds) => openings.candidates = Some(openings.tree.candidates(bounds, limit).into_iter()),
                None if openings.next < openings.holes.len() => openings.next += 1,
                None => {
                    self.openings = None;
                    self.island += 1;
                }
            }
        }
        false
    }
}

/// The holes of one island as material, indexed by their bounds.
fn island_openings(island: &Regions) -> Result<Openings, String> {
    let holes: Vec<_> = island.hole_regions().map_err(|error| error.to_string())?.into_iter().filter(|hole| hole.bounds_nm().is_some()).collect();
    let tree = Tree::new(holes.iter().filter_map(Regions::bounds_nm).collect());
    Ok(Openings { holes, tree, next: 0, candidates: None })
}

/// Measure the web between openings `a < b` of one island. Openings that overlap or touch, a
/// web at or above the limit, a witness segment that leaves the island's poured copper and a
/// web inside one of the plane's own thermal reliefs are not reported. The middle is halfway
/// between the closest boundary points of the two openings. A pair that cannot be measured is
/// reported as unchecked.
fn measure(plane: &Plane, island: &Regions, holes: &[Regions], [a, b]: [usize; 2], limit: f64) -> Option<Violation> {
    let (first, second) = (&holes[a], &holes[b]);
    let fallback = || first.bounds_nm().map_or(Point { x_nm: 0, y_nm: 0 }, center);
    let unmeasured =
        |reason: String| Some(unavailable(&plane.name, &format!("two openings could not be measured: {reason}"), fallback(), plane.zone));
    let gap = match first.material_gap_nm(second) {
        Ok(Some(gap)) => gap,
        Ok(None) => return None,
        Err(error) => return unmeasured(error.to_string()),
    };
    if gap < TOUCH_NM || gap >= limit {
        return None;
    }
    let [[x0, y0], [x1, y1]] = match first.nearest_boundary_points_nm(second) {
        Ok(Some(points)) => points,
        Ok(None) => return None,
        Err(error) => return unmeasured(error.to_string()),
    };
    let at = Point { x_nm: ((x0 + x1) / 2.).round() as i64, y_nm: ((y0 + y1) / 2.).round() as i64 };
    let (x, y) = (at.x_nm as f64, at.y_nm as f64);
    for relief in &plane.reliefs {
        let Some([left, bottom, right, top]) = relief.bounds_nm() else { continue };
        if (left..=right).contains(&x) && (bottom..=top).contains(&y) {
            // Box corners can contain unrelated webs outside a rounded or rotated pad.
            match relief.contains([at.x_nm, at.y_nm]) {
                Ok(Some(false)) => {}
                Ok(Some(true) | None) => return None, // Include the spoke's landing on the gap boundary.
                Err(error) => return unmeasured(error.to_string()),
            }
        }
    }
    match island.contains_open_segment([x0, y0], [x1, y1]) {
        Ok(true) => {}
        Ok(false) => return None,
        Err(error) => return unmeasured(error.to_string()),
    }
    Some(Violation {
        origin: Default::default(),
        kind: Kind::PlanePerforation,
        message: format!("{} plane web {} is below the {} rule", plane.name, mm(gap), mm(limit)),
        at,
        items: vec![plane.zone.to_string()],
        clearance: None,
        nets: Vec::new(),
        measure: Some(super::Measure { layer: Some(plane.layer), ..super::Measure::new(gap, limit.round() as i64) }),
    })
}

#[test]
fn web_in_corner_of_round_thermal_bounds_is_reported() {
    let relief = Regions::circle([0, 0], 10_600_000).unwrap();
    let holes = [[4_150_000, 4_950_000], [4_950_000, 4_150_000]].map(|at| Regions::circle(at, 1_000_000).unwrap());
    let mut island = Regions::circle([0, 0], 20_000_000).unwrap();
    for hole in &holes {
        island = island.boolean(hole, pcbcraft_geometry::planar::Operation::Difference).unwrap();
    }
    let plane = Plane { fill: 0, zone: Uuid::nil(), layer: Uuid::nil(), name: "Front".into(), reliefs: vec![relief] };
    let finding = measure(&plane, &island, &holes, [0, 1], 200_000.).expect("the diagonal web clears the relief");
    assert_eq!(finding.kind, Kind::PlanePerforation);
    assert!((finding.at.x_nm - 4_550_000).abs() < 1_000);
    assert!((finding.at.y_nm - 4_550_000).abs() < 1_000);
    assert!(measure(&plane, &island, &holes, [0, 1], 100_000.).is_none());
}

/// The middle of a box, rounded to the board grid.
fn center([x0, y0, x1, y1]: [f64; 4]) -> Point {
    Point { x_nm: ((x0 + x1) / 2.).round() as i64, y_nm: ((y0 + y1) / 2.).round() as i64 }
}

/// A finding that the plane web rule could not check part of a plane, with the reason.
fn unavailable(layer: &str, reason: &str, at: Point, zone: Uuid) -> Violation {
    Violation {
        origin: Default::default(),
        kind: Kind::PlanePerforationUnavailable,
        message: format!("{layer} plane web could not be checked: {reason}"),
        at,
        items: vec![zone.to_string()],
        clearance: None,
        nets: Vec::new(),
        measure: None,
    }
}
