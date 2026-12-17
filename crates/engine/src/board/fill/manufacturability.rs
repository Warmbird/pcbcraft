//! Read-only shape diagnostics on retained analytic fill, not the authored outline or mesh.
use super::{
    Problem, ProblemKind, check_cancel,
    opening::{WindowLoss, open_island},
    opening_radius_nm,
};
use crate::schematic::Point;
use pcbcraft_geometry::planar::{Edge, Regions, TOLERANCE_NM};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

/// Distinguish a narrow, flat-ended finger from an ordinary bevel. Single tips
/// belong to the separate angle rule, independent of this width heuristic.
const MIN_BEVEL_DEG: f64 = 30.;

/// Inspect one retained island. Keep width findings private until all of its scraps
/// have been classified; an actual geometry refusal remains a shape-check finding.
pub(super) struct IslandCheck {
    zone: Uuid,
    width_nm: i64,
    angle_deg: u8,
    anchor: Point,
    layer_prefix: Option<String>,
    phase: ShapePhase,
}

enum ShapePhase {
    Angles,
    Width(WidthCheck),
    Done,
}

impl IslandCheck {
    pub(super) fn new(zone: Uuid, width_nm: i64, angle_deg: u8, anchor: Point, layer_prefix: Option<String>) -> Self {
        Self { zone, width_nm, angle_deg, anchor, layer_prefix, phase: ShapePhase::Angles }
    }

    pub(super) fn is_done(&self) -> bool {
        matches!(self.phase, ShapePhase::Done)
    }

    pub(super) fn window_progress(&self) -> Option<usize> {
        if let ShapePhase::Width(WidthCheck { phase: WidthPhase::Windows(windows), .. }) = &self.phase {
            Some(windows.windows_visited())
        } else {
            None
        }
    }

    pub(super) fn step(&mut self, region: &Regions, problems: &mut Vec<Problem>, canceled: Option<&AtomicBool>) -> Result<(), String> {
        check_cancel(canceled)?;
        let zone = self.zone;
        let prefix = self.layer_prefix.as_deref();
        let mut report = |kind, at, message: String| {
            let message = match prefix {
                Some(name) => format!("{name}: {message}"),
                None => message,
            };
            problems.push(Problem { kind, zone, message, at, items: Vec::new() });
        };
        match &mut self.phase {
            ShapePhase::Angles => {
                let angle_deg = self.angle_deg;
                let angles = region.corners_below(f64::from(angle_deg));
                check_cancel(canceled)?;
                match angles {
                    Ok(points) => {
                        for [x, y] in points {
                            check_cancel(canceled)?;
                            report(ProblemKind::AcuteAngle, point(x, y), format!("Filled copper has a corner below {angle_deg}°."));
                        }
                    }
                    Err(err) => report(ProblemKind::ShapeCheckUnavailable, self.anchor, format!("Could not check filled copper angles: {err}")),
                }
                self.phase = if opening_radius_nm(self.width_nm) > 0 { ShapePhase::Width(WidthCheck::new(self.width_nm)) } else { ShapePhase::Done };
            }
            ShapePhase::Width(width) => {
                let result = width.step(region, canceled);
                // Do not turn a canceled opening, window or merge into an unavailable finding.
                check_cancel(canceled)?;
                match result {
                    Ok(None) => return Ok(()),
                    Ok(Some(points)) => {
                        for at in points {
                            check_cancel(canceled)?;
                            report(ProblemKind::Sliver, at, format!("Filled copper has a sliver or neck below {} nm.", self.width_nm));
                        }
                    }
                    Err(err) => report(ProblemKind::ShapeCheckUnavailable, self.anchor, format!("Could not check filled copper width: {err}")),
                }
                self.phase = ShapePhase::Done;
            }
            ShapePhase::Done => {}
        }
        Ok(())
    }
}

struct WidthCheck {
    radius: f64,
    phase: WidthPhase,
    points: Vec<Point>,
}

enum WidthPhase {
    Whole,
    Windows(Box<WindowLoss>),
    Scraps { disappeared: bool, pending: std::vec::IntoIter<Regions> },
}

impl WidthCheck {
    fn new(width_nm: i64) -> Self {
        Self { radius: opening_radius_nm(width_nm) as f64, phase: WidthPhase::Whole, points: Vec::new() }
    }

    fn step(&mut self, region: &Regions, canceled: Option<&AtomicBool>) -> Result<Option<Vec<Point>>, String> {
        check_cancel(canceled)?;
        match &mut self.phase {
            WidthPhase::Whole => {
                let result = open_island(region, self.radius, canceled);
                check_cancel(canceled)?;
                self.phase = match result {
                    Ok((opened, removed)) => {
                        WidthPhase::Scraps { disappeared: opened.is_empty(), pending: removed.islands().collect::<Vec<_>>().into_iter() }
                    }
                    Err(_) => WidthPhase::Windows(Box::new(WindowLoss::new(region, 0)?)),
                };
            }
            WidthPhase::Windows(windows) => {
                if let Some(lost) = windows.step(region, self.radius, canceled)? {
                    self.phase = WidthPhase::Scraps { disappeared: false, pending: lost.into_iter() };
                }
            }
            WidthPhase::Scraps { disappeared, pending } => {
                let Some(removed) = pending.next() else { return Ok(Some(std::mem::take(&mut self.points))) };
                if let Some(at) = classify_scrap(&removed, self.radius, *disappeared)? {
                    self.points.push(at);
                }
            }
        }
        Ok(None)
    }
}

fn classify_scrap(removed: &Regions, radius: f64, disappeared: bool) -> Result<Option<Point>, String> {
    if disappeared {
        return scrap_marker(removed).map(Some);
    }
    let Some(perimeter) = removed.opening_scrap_perimeter_nm(radius, MIN_BEVEL_DEG).map_err(|e| e.to_string())? else { return Ok(None) };
    let area = removed.area().map_err(|e| e.to_string())?;
    // Opening already tests width. Use perimeter only to reject tolerance-scale fringes;
    // a real non-cap loss can be short and leave connectivity unchanged (e.g. a stub).
    if area.value_nm2 - area.error_bound_nm2 <= TOLERANCE_NM * perimeter / 2. {
        return Ok(None);
    }
    scrap_marker(removed).map(Some)
}

/// A bent or hollow scrap can have its center in air. Probe the integer grid near
/// long edge midpoints first, checking the rounded result against the actual holes
/// and curves. Limit full containment scans even on dense assembled boundaries.
fn scrap_marker(removed: &Regions) -> Result<Point, String> {
    let inside = |p: Point| removed.contains([p.x_nm, p.y_nm]).map(|v| v == Some(true)).map_err(|e| e.to_string());
    let [x0, y0, x1, y1] = removed.bounds_nm().ok_or("Removed copper has no bounds.")?;
    let center = point((x0 + x1) / 2., (y0 + y1) / 2.);
    if inside(center)? {
        return Ok(center);
    }
    let start = |edge: Edge| match edge {
        Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
    };
    let mut probes = Vec::new();
    for boundary in removed.boundaries().map_err(|e| e.to_string())? {
        let edges = boundary.outer;
        for (&edge, &next) in edges.iter().zip(edges.iter().cycle().skip(1)) {
            let [x, y] = start(edge);
            probes.push(match edge {
                Edge::Line { .. } => {
                    let [u, v] = start(next);
                    ((u - x).hypot(v - y), point((x + u) / 2., (y + v) / 2.))
                }
                Edge::Arc { center_nm: [cx, cy], radius_nm, sweep_rad, .. } => {
                    let (sin, cos) = (sweep_rad / 2.).sin_cos();
                    let mid = point(cx + cos * (x - cx) - sin * (y - cy), cy + sin * (x - cx) + cos * (y - cy));
                    (radius_nm * sweep_rad.abs(), mid)
                }
            });
        }
    }
    probes.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, mid) in probes.into_iter().take(8) {
        for dx in -1..=1 {
            for dy in -1..=1 {
                let candidate = Point { x_nm: mid.x_nm + dx, y_nm: mid.y_nm + dy };
                if inside(candidate)? {
                    return Ok(candidate);
                }
            }
        }
    }
    Err("Could not locate an integer point inside removed copper.".into())
}

/// Round a bounded analytic location only at the report boundary, not during measurement.
fn point(x: f64, y: f64) -> Point {
    Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slivers(region: &Regions, width_nm: i64) -> Result<Vec<Point>, String> {
        let mut check = WidthCheck::new(width_nm);
        loop {
            if let Some(points) = check.step(region, None)? {
                return Ok(points);
            }
        }
    }

    /// A strip 2 nm narrower than the threshold collapses completely under the shared
    /// [`opening_radius_nm`] radius and reports a sliver, whereas an equal-width strip keeps its
    /// copper except for small rounds at its four corners.
    #[test]
    fn sliver_check_distinguishes_the_first_rejected_integer_width() -> Result<(), String> {
        let strip = |width| Regions::polygon(&[[0, 0], [1_000_000, 0], [1_000_000, width], [0, width]]).map_err(|e| e.to_string());
        assert_eq!(slivers(&strip(80_000)?, 150_000)?, vec![Point { x_nm: 500_000, y_nm: 40_000 }]);
        assert_eq!(slivers(&strip(149_998)?, 150_000)?, vec![Point { x_nm: 500_000, y_nm: 74_999 }]);
        assert!(slivers(&strip(150_000)?, 150_000)?.is_empty());
        Ok(())
    }

    #[test]
    fn sliver_markers_stay_on_bent_and_hollow_scraps() -> Result<(), String> {
        use super::super::{clip, rect};
        use pcbcraft_geometry::planar::Operation;

        let stock = rect([0, 0, 1_000_000, 1_000_000])?;
        for end in [1_100_000, 920_000] {
            let cut = rect([80_000, 80_000, end, end])?;
            let strip = clip(&stock, &cut, Operation::Difference)?;
            let points = slivers(&strip, 150_000)?;
            assert_eq!(points.len(), 1);
            let at = points[0];
            assert_eq!(strip.contains([at.x_nm, at.y_nm]).map_err(|e| e.to_string())?, Some(true));
            assert_eq!(classify_scrap(&strip, 74_999., false)?, Some(at));
        }
        Ok(())
    }

    /// Opening cuts one short web in each fixture without disconnecting the plane.
    #[test]
    fn sliver_check_locates_short_webs_that_merge_holes_without_splitting_copper() -> Result<(), String> {
        use super::super::{clip, rect};
        use pcbcraft_geometry::planar::Operation;

        let stock = rect([0, 0, 2_000_000, 2_000_000])?;
        // A 50 x 80 µm web. The opening can join the two voids (or join one to
        // the exterior) even though copper still connects around the other sides.
        let left = rect([600_000, 960_000, 975_000, 1_040_000])?;
        let right = rect([1_025_000, 960_000, 1_400_000, 1_040_000])?;
        let edge = rect([50_000, 960_000, 425_000, 1_040_000])?;
        let two = clip(&clip(&stock, &left, Operation::Difference)?, &right, Operation::Difference)?;
        let one = clip(&stock, &edge, Operation::Difference)?;
        // At the straight edge, rounded regrowth of the 74_999 nm-inset corner spans [0, 74_999],
        // placing the removed scrap's bounding midpoint at 37_500 nm inside the 50 µm web.
        for (region, holes, expected_x) in [(two, 2, 1_000_000), (one, 1, 37_500)] {
            assert_eq!((region.region_count(), region.hole_count()), (1, holes));
            let (opened, _) = open_island(&region, opening_radius_nm(150_000) as f64, None)?;
            assert_eq!((opened.region_count(), opened.hole_count()), (1, holes - 1));
            let mut problems = Vec::new();
            let mut check = IslandCheck::new(Uuid::nil(), 150_000, 45, Point { x_nm: 0, y_nm: 0 }, None);
            while !check.is_done() {
                check.step(&region, &mut problems, None)?;
            }
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert!(matches!(problems[0].kind, ProblemKind::Sliver), "{problems:?}");
            assert!((problems[0].at.x_nm - expected_x).abs() <= 1, "{problems:?}");
        }
        Ok(())
    }
}
