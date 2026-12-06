//! Region stitching: a grid of same-net vias placed only where two or more zones overlap.
//!
//! Candidate sites come from a regular grid over the zones' common area; a site counts only
//! when the whole via disk lies inside every addressed zone outline. Each placed via carries
//! the zones' net and the caller's stitch group. The board's own design check decides which
//! sites stay: a site whose via appears in any finding (clearance, short, board edge and the
//! rest) is skipped and reported, so the placed vias never add a design-check finding.
use crate::{
    CommandError, Project, Session,
    board::{drc::Kind, track::Via, view::BoardTarget, work::yield_unit, zones::Zone},
    nets::NetAddress,
    schematic::Point,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Place a grid of stitching vias where same-net zones on different layers overlap.
pub const STITCH_ZONES: &str = "pcb.stitch_zones";
/// The largest grid pitch accepted, in nanometers.
pub const MAX_STITCH_PITCH_NM: i64 = 100_000_000;
/// The most sites one request may place.
pub const MAX_STITCH_SITES: usize = 4096;
/// The most grid points one request may scan.
const MAX_GRID_POINTS: i64 = 1 << 20;

/// Ray-casting point-in-polygon; boundary points need the separate edge-distance test.
fn inside(x: f64, y: f64, polygon: &[Point]) -> bool {
    let mut result = false;
    for (i, a) in polygon.iter().enumerate() {
        let b = polygon[(i + 1) % polygon.len()];
        let (ax, ay, bx, by) = (a.x_nm as f64, a.y_nm as f64, b.x_nm as f64, b.y_nm as f64);
        if (ay > y) != (by > y) && x < ax + (y - ay) * (bx - ax) / (by - ay) {
            result = !result;
        }
    }
    result
}

/// Shortest distance from a point to the closed outline's edges.
fn edge_distance(x: f64, y: f64, polygon: &[Point]) -> f64 {
    polygon
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let b = polygon[(i + 1) % polygon.len()];
            let (ax, ay, dx, dy) = (a.x_nm as f64, a.y_nm as f64, (b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
            let length = dx * dx + dy * dy;
            let t = if length > 0. { (((x - ax) * dx + (y - ay) * dy) / length).clamp(0., 1.) } else { 0. };
            (x - ax - t * dx).hypot(y - ay - t * dy)
        })
        .fold(f64::INFINITY, f64::min)
}

/// Grid sites whose disk of `radius_nm` lies inside every zone outline, row by row from the
/// lower left corner of the zones' common bounding box.
async fn overlap_sites(zones: &[&Zone], pitch_nm: i64, radius_nm: i64) -> Result<Vec<Point>, CommandError> {
    let bound = |pick: fn(&Point) -> i64, low: bool| {
        let extremes = zones.iter().map(|zone| {
            let values = zone.points.iter().map(pick);
            if low { values.min().unwrap_or(i64::MAX) } else { values.max().unwrap_or(i64::MIN) }
        });
        if low { extremes.max().unwrap_or(i64::MAX) } else { extremes.min().unwrap_or(i64::MIN) }
    };
    let (x0, y0) = (bound(|p| p.x_nm, true).saturating_add(radius_nm), bound(|p| p.y_nm, true).saturating_add(radius_nm));
    let (x1, y1) = (bound(|p| p.x_nm, false).saturating_sub(radius_nm), bound(|p| p.y_nm, false).saturating_sub(radius_nm));
    if x1 < x0 || y1 < y0 {
        return Ok(Vec::new());
    }
    let (columns, rows) = ((x1 - x0) / pitch_nm + 1, (y1 - y0) / pitch_nm + 1);
    if columns.saturating_mul(rows) > MAX_GRID_POINTS {
        return Err(CommandError::CapExceeded(format!("the overlap holds more than {MAX_GRID_POINTS} grid points at this pitch")));
    }
    let mut sites = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            yield_unit().await;
            let at = Point { x_nm: x0 + column * pitch_nm, y_nm: y0 + row * pitch_nm };
            let (x, y) = (at.x_nm as f64, at.y_nm as f64);
            if zones.iter().all(|zone| inside(x, y, &zone.points) && edge_distance(x, y, &zone.points) >= radius_nm as f64) {
                if sites.len() == MAX_STITCH_SITES {
                    return Err(CommandError::CapExceeded(format!("the overlap holds more than {MAX_STITCH_SITES} sites at this pitch")));
                }
                sites.push(at);
            }
        }
    }
    Ok(sites)
}

/// Read an optional positive integer parameter.
fn optional(params: &Value, name: &str) -> Result<Option<i64>, CommandError> {
    params.get(name).map(|value| value.as_i64().ok_or_else(|| CommandError::InvalidParams(format!("{name} must be an integer")))).transpose()
}

impl Session {
    /// Place stitching vias in the overlap of the addressed same-net zones in one undo step,
    /// or report them without editing when `dry_run` is true. Sites whose via would take part
    /// in any design-check finding are skipped with the finding's rule. A request that places
    /// nothing leaves the revision and history alone.
    pub(crate) fn stitch_zones(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(STITCH_ZONES, params)?;
        while !job.step(128) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Stitch planning returned no candidate".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Stitch planning returned no report".into()))
    }
}

type Prepared = Result<(Option<Project>, Value), CommandError>;

/// An unfinished request owns only an immutable source; cancellation drops the private calculation.
pub(crate) struct Planner(std::pin::Pin<Box<dyn std::future::Future<Output = Prepared> + Send>>);
impl Planner {
    pub(crate) fn new(project: Arc<Project>, target: BoardTarget, params: Arc<Value>) -> Self {
        Self(Box::pin(async move { prepare(&project, target, &params).await }))
    }
    pub(crate) fn step(&mut self, budget: usize) -> Option<Prepared> {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        for _ in 0..budget {
            if let std::task::Poll::Ready(value) = self.0.as_mut().poll(&mut cx) {
                return Some(value);
            }
        }
        None
    }
}

/// Collect candidates against one captured board and validate each surviving batch with its own geometry.
async fn prepare(project: &Project, target: BoardTarget, params: &Value) -> Prepared {
    let ids: Vec<Uuid> = serde_json::from_value(params["zones"].clone()).map_err(|error| CommandError::InvalidParams(format!("zones: {error}")))?;
    let unique: BTreeSet<Uuid> = ids.iter().copied().collect();
    if unique.len() < 2 || unique.len() != ids.len() {
        return Err(CommandError::InvalidParams("choose at least two distinct zones".into()));
    }
    let by_id: BTreeMap<_, _> = project.board.zones.iter().map(|zone| (zone.id, zone)).collect();
    let zones = unique
        .iter()
        .map(|id| by_id.get(id).copied().ok_or_else(|| CommandError::NotFound(format!("unknown zone {id}"))))
        .collect::<Result<Vec<_>, _>>()?;
    let net = zones[0].net;
    if zones.iter().any(|zone| zone.net != net) {
        return Err(CommandError::InvalidParams("stitched zones must share one net".into()));
    }
    if zones.iter().map(|zone| zone.layer).collect::<BTreeSet<_>>().len() < 2 {
        return Err(CommandError::InvalidParams("stitched zones must lie on at least two copper layers".into()));
    }
    let address = NetAddress { project: project.id, scope: project.net_scope(), net };
    if project.via_net_state(address) != "active" {
        return Err(CommandError::InvalidParams("the zones' net is not active; resolve it before stitching".into()));
    }
    let group = params["group"]
        .as_str()
        .and_then(|text| Uuid::parse_str(text).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| CommandError::InvalidParams("group must be a non-nil UUID".into()))?;
    let view = project.board_view(target).ok_or_else(|| CommandError::NotFound("board is unavailable".into()))?;
    if !view.zone_fill_enabled() {
        return Err(CommandError::Unavailable("Pour copper before stitching zones".into()));
    }
    let values = view.effective_rules().values;
    let diameter_nm = optional(params, "via_diameter_nm")?.unwrap_or(values.preferred_via_diameter_nm);
    let drill_nm = optional(params, "via_drill_nm")?.unwrap_or(values.preferred_via_drill_nm);
    if drill_nm <= 0 || drill_nm >= diameter_nm {
        return Err(CommandError::InvalidParams("the via drill must be positive and smaller than its diameter".into()));
    }
    let pitch_nm = optional(params, "pitch_nm")?.ok_or_else(|| CommandError::InvalidParams("pitch_nm is required".into()))?;
    if pitch_nm <= diameter_nm || pitch_nm > MAX_STITCH_PITCH_NM {
        return Err(CommandError::InvalidParams(format!(
            "pitch_nm must exceed the via diameter so stitched vias stay apart, up to {MAX_STITCH_PITCH_NM}"
        )));
    }
    let sites = overlap_sites(&zones, pitch_nm, diameter_nm / 2 + diameter_nm % 2).await?;
    let occupied: BTreeSet<_> = project.board.vias.iter().map(|via| (via.at.x_nm, via.at.y_nm)).collect();
    let free: Vec<_> = sites.iter().copied().filter(|at| !occupied.contains(&(at.x_nm, at.y_nm))).collect();
    if project.board.vias.len() + free.len() > super::super::track::MAX_VIAS {
        return Err(CommandError::CapExceeded(format!("a board can hold at most {} vias", super::super::track::MAX_VIAS)));
    }
    let mut placed = BTreeMap::new();
    for at in free {
        let id = crate::fresh_id()?;
        placed.insert(
            id,
            Via {
                id,
                net_assignment: Some(address),
                locked: false,
                stitch_group: Some(group),
                protection: None,
                at,
                diameter_nm,
                drill_nm,
                test_points: Default::default(),
            },
        );
    }
    let mut skipped = Vec::new();
    let next = loop {
        yield_unit().await;
        let mut next = project.clone();
        // A trial fill must not replace the live board's source-keyed cache during preview.
        next.board_fill = Arc::default();
        let mut vias = project.board.vias.clone();
        vias.extend(placed.values().cloned());
        vias.sort_by_key(|via| via.id);
        Arc::make_mut(&mut next.board).vias = vias;
        if placed.is_empty() {
            break next;
        }
        let candidate = next.board_view(target).ok_or_else(|| CommandError::NotFound("board is unavailable".into()))?;
        let report = candidate.check_design(values);
        let mut flagged: BTreeMap<Uuid, Kind> = BTreeMap::new();
        for violation in &report.violations {
            for item in &violation.items {
                if let Some(id) = Uuid::parse_str(item).ok().filter(|id| placed.contains_key(id)) {
                    flagged.entry(id).or_insert(violation.kind);
                }
            }
        }
        if flagged.is_empty() {
            if report.violations.len() < report.total {
                return Err(CommandError::Unavailable("the board has too many design findings to verify stitching vias".into()));
            }
            break next;
        }
        for (id, kind) in flagged {
            if let Some(via) = placed.remove(&id) {
                skipped.push((via.at, kind));
            }
        }
    };
    let dry_run = params["dry_run"].as_bool().unwrap_or(false);
    // Report in scan order, independent of the random IDs or the DRC pass that found each site.
    skipped.sort_by_key(|(at, _)| (at.y_nm, at.x_nm));
    let skipped: Vec<_> = skipped.into_iter().map(|(at, rule)| json!({"at": at, "rule": rule})).collect();
    let mut vias: Vec<_> = placed.values().collect();
    vias.sort_by_key(|via| (via.at.y_nm, via.at.x_nm));
    let vias: Vec<_> = vias.into_iter().map(|via| json!({"id": via.id, "at": via.at})).collect();
    let report = json!({
        "board": target.board,
        "dry_run": dry_run,
        "group": group,
        "net": net,
        "zones": unique,
        "sites": sites.len(),
        "occupied": sites.len() - placed.len() - skipped.len(),
        "placed": placed.len(),
        "vias": vias,
        "skipped": skipped,
    });
    Ok(((!dry_run && !placed.is_empty()).then_some(next), json!({"stitching": report})))
}

#[cfg(test)]
mod tests;
