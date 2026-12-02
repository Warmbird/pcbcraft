//! Object-level checks, shared by synchronous commands and cooperative editor jobs.
use super::{
    ObjectFinding, ObjectFindingsReport, ObjectKind, RuleResult,
    batch::{Meter, pin_position},
};
use crate::{
    Project, SheetTarget, no_connect,
    schematic::{GRID_NM, Point, Terminal, WireEndpoint, wiring::PinNumber},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    task::{Context, Poll, Waker},
};

fn finish<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return output;
        }
    }
}
pub(super) fn synchronous(project: &Project, revision: u64, kind: ObjectKind) -> RuleResult {
    let sheets = project.sheets.iter().enumerate().map(|(i, sheet)| (sheet.sheet_id, i)).collect();
    finish(evaluate(project, revision, kind, &Meter::unlimited(), &sheets, &mut Scratch::default()))
}

type Rows = BTreeMap<(i64, i64), i64>;
#[derive(Default)]
pub(super) struct WireContacts {
    horizontal: Rows,
    vertical: Rows,
}
impl WireContacts {
    fn add(&mut self, a: Point, b: Point) {
        fn insert(rows: &mut Rows, row: i64, a: i64, b: i64) {
            let end = a.max(b);
            rows.entry((row, a.min(b))).and_modify(|old| *old = (*old).max(end)).or_insert(end);
        }
        if a.y_nm == b.y_nm {
            insert(&mut self.horizontal, a.y_nm, a.x_nm, b.x_nm);
        }
        if a.x_nm == b.x_nm {
            insert(&mut self.vertical, a.x_nm, a.y_nm, b.y_nm);
        }
    }
    async fn seal(&mut self, meter: &Meter) {
        for intervals in [&mut self.horizontal, &mut self.vertical] {
            let mut row = None;
            let mut end = i64::MIN;
            for (&(fixed, _), value) in intervals {
                meter.visit().await;
                if row != Some(fixed) {
                    row = Some(fixed);
                    end = i64::MIN;
                }
                end = end.max(*value);
                *value = end;
            }
        }
    }
    #[cfg(test)]
    pub(super) fn from_paths(paths: impl IntoIterator<Item = Vec<Point>>) -> Self {
        let mut index = Self::default();
        for path in paths {
            if let Some(&p) = path.first() {
                index.add(p, p);
            }
            for pair in path.windows(2) {
                index.add(pair[0], pair[1]);
            }
        }
        finish(index.seal(&Meter::unlimited()));
        index
    }
    pub(super) fn contains(&self, at: Point) -> bool {
        let on = |rows: &Rows, row, x| rows.range((row, i64::MIN)..=(row, x)).next_back().is_some_and(|(_, &end)| x <= end);
        on(&self.horizontal, at.y_nm, at.x_nm) || on(&self.vertical, at.x_nm, at.y_nm)
    }
}

/// Geometric anchors only join a wire without an explicit endpoint when they are
/// ordinary net labels or power terminals. Look up a marker on a leg, not every
/// marker against every wire; a bare crossing is deliberately not a connection.
#[derive(Default)]
struct Markers {
    horizontal: BTreeSet<(i64, i64)>,
    vertical: BTreeSet<(i64, i64)>,
}
impl Markers {
    fn insert(&mut self, at: Point) {
        self.horizontal.insert((at.y_nm, at.x_nm));
        self.vertical.insert((at.x_nm, at.y_nm));
    }
    fn on_leg(&self, a: Point, b: Point) -> bool {
        let on = |rows: &BTreeSet<(i64, i64)>, row, a: i64, b: i64| rows.range((row, a.min(b))..=(row, a.max(b))).next().is_some();
        (a.y_nm == b.y_nm && on(&self.horizontal, a.y_nm, a.x_nm, b.x_nm)) || (a.x_nm == b.x_nm && on(&self.vertical, a.x_nm, a.y_nm, b.y_nm))
    }
}
impl ObjectFindingsReport {
    fn record(&mut self, kind: ObjectKind, object: impl FnOnce() -> String, sheet: SheetTarget, at: Point) {
        self.total_findings += 1;
        if self.findings.len() == no_connect::MAX_FINDINGS {
            self.truncated = true;
            return;
        }
        let rule = match kind {
            ObjectKind::Wire => super::FLOATING_WIRE.id,
            ObjectKind::NetLabel => super::FLOATING_NET_LABEL.id,
            ObjectKind::PowerObject => super::FLOATING_POWER_OBJECT.id,
        };
        let object = object();
        self.findings.push(ObjectFinding { key: format!("{rule}/{object}"), rule, severity: "warning", object, kind, sheet, at });
    }
}

/// Keep sheet-sized indexes outside the interruptible evaluation future. Discarding
/// loop cursors must not drop a whole sheet's maps in the editor's first retirement poll.
#[derive(Default)]
pub(super) struct Scratch {
    pos: BTreeMap<WireEndpoint, Point>,
    contacts: BTreeSet<(i64, i64)>,
    markers: Markers,
    candidates: BTreeMap<u64, (WireEndpoint, Point)>,
    wired: BTreeSet<WireEndpoint>,
    routes: WireContacts,
    adjacent: BTreeMap<u64, Vec<u64>>,
    pending: Vec<u64>,
    anchored: BTreeSet<u64>,
}
impl Scratch {
    pub(super) fn retire_one(&mut self) -> bool {
        self.pos.pop_first().is_some()
            || self.contacts.pop_first().is_some()
            || self.markers.horizontal.pop_first().is_some()
            || self.markers.vertical.pop_first().is_some()
            || self.candidates.pop_first().is_some()
            || self.wired.pop_first().is_some()
            || self.routes.horizontal.pop_first().is_some()
            || self.routes.vertical.pop_first().is_some()
            || self.adjacent.pop_first().is_some()
            || self.pending.pop().is_some()
            || self.anchored.pop_first().is_some()
    }
}

pub(super) async fn evaluate(
    project: &Project,
    revision: u64,
    kind: ObjectKind,
    meter: &Meter,
    sheets: &BTreeMap<uuid::Uuid, usize>,
    scratch: &mut Scratch,
) -> RuleResult {
    let mut report = ObjectFindingsReport { project: project.id(), revision, findings: Vec::new(), total_findings: 0, truncated: false };
    for sheet in project.sheets.iter() {
        meter.visit().await;
        if (kind == ObjectKind::Wire && sheet.wires.is_empty())
            || (kind == ObjectKind::NetLabel && sheet.net_labels.is_empty())
            || (kind == ObjectKind::PowerObject && sheet.symbols.is_empty())
        {
            continue;
        }
        if kind == ObjectKind::PowerObject {
            let mut has_power = false;
            for symbol in sheet.symbols.iter() {
                meter.visit().await;
                if symbol.definition.power_terminal().is_some() {
                    has_power = true;
                    break;
                }
            }
            if !has_power {
                continue;
            }
        }
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let Scratch { pos, contacts, markers, candidates, wired, routes, adjacent, pending, anchored } = scratch;
        for label in sheet.net_labels.iter() {
            meter.visit().await;
            if !label.style.contact() {
                continue;
            }
            let end = WireEndpoint::NetLabel(label.id);
            pos.insert(end, label.at);
            match kind {
                ObjectKind::Wire => markers.insert(label.at),
                ObjectKind::NetLabel => {
                    candidates.insert(label.id, (end, label.at));
                }
                ObjectKind::PowerObject => {
                    contacts.insert((label.at.x_nm, label.at.y_nm));
                }
            }
        }
        for symbol in sheet.symbols.iter() {
            meter.visit().await;
            let power = symbol.definition.power_terminal();
            for pin in symbol.unit_definition().pins() {
                meter.pin().await;
                let Some(number) = PinNumber::new(&pin.number) else { continue };
                let at = pin_position(symbol, pin.offset);
                let end = WireEndpoint::Terminal(Terminal::from_pin_number(symbol.ordinal, number));
                pos.insert(end, at);
                if kind == ObjectKind::NetLabel || (kind == ObjectKind::PowerObject && power.is_none()) {
                    contacts.insert((at.x_nm, at.y_nm));
                }
                if power == Some(pin.number.as_str()) {
                    match kind {
                        ObjectKind::Wire => markers.insert(at),
                        ObjectKind::PowerObject => {
                            candidates.insert(symbol.ordinal, (end, at));
                        }
                        ObjectKind::NetLabel => {}
                    }
                }
            }
        }
        for label in sheet.labels.iter() {
            meter.visit().await;
            pos.insert(WireEndpoint::Label(label.id), label.at);
            contacts.insert((label.at.x_nm, label.at.y_nm));
        }
        for block in sheet.subsheets.iter() {
            meter.visit().await;
            if let Some(&ci) = sheets.get(&block.child) {
                let child = &project.sheets[ci];
                let authored = block.size.unwrap_or(Point { x_nm: 16 * GRID_NM, y_nm: 10 * GRID_NM });
                let mut size = Point { x_nm: authored.x_nm.max(8 * GRID_NM), y_nm: authored.y_nm.max(6 * GRID_NM) };
                for label in child.labels.iter() {
                    meter.visit().await;
                    label.grow_parent_size(&mut size);
                }
                for label in child.labels.iter() {
                    meter.visit().await;
                    let at = label.parent_appearance(block.at, size).at;
                    pos.insert(WireEndpoint::SheetPin(label.id), at);
                    contacts.insert((at.x_nm, at.y_nm));
                }
            }
        }
        for (&id, &at) in sheet.junctions.iter() {
            meter.visit().await;
            pos.insert(WireEndpoint::Junction(id), at);
        }
        for wire in sheet.wires.iter() {
            meter.visit().await;
            let ends = wire.endpoints();
            let mut seed = ends.iter().any(|e| !matches!(e, WireEndpoint::Junction(_)));
            if kind != ObjectKind::Wire {
                wired.extend(ends);
            }
            if (kind != ObjectKind::Wire || (!seed && !markers.horizontal.is_empty()))
                && let [Some(&a), Some(&b)] = ends.map(|e| pos.get(&e))
            {
                // Path generation itself is bounded by the native per-wire bend cap.
                let path = crate::wire::wire_path(wire, a, b);
                for (a, b) in path.first().map(|&p| (p, p)).into_iter().chain(path.windows(2).map(|pair| (pair[0], pair[1]))) {
                    meter.visit().await;
                    if kind == ObjectKind::Wire {
                        if markers.on_leg(a, b) {
                            seed = true;
                            break;
                        }
                    } else {
                        routes.add(a, b);
                    }
                }
            }
            if kind == ObjectKind::Wire {
                if let [WireEndpoint::Junction(a), WireEndpoint::Junction(b)] = ends {
                    adjacent.entry(a).or_default().push(b);
                    adjacent.entry(b).or_default().push(a);
                }
                if seed {
                    for end in ends {
                        if let WireEndpoint::Junction(id) = end
                            && anchored.insert(id)
                        {
                            pending.push(id);
                        }
                    }
                }
            }
        }
        if kind == ObjectKind::Wire {
            while let Some(id) = pending.pop() {
                meter.visit().await;
                if let Some(neighbors) = adjacent.remove(&id) {
                    for n in neighbors {
                        meter.visit().await;
                        if anchored.insert(n) {
                            pending.push(n);
                        }
                    }
                }
            }
            for wire in sheet.wires.iter() {
                meter.visit().await;
                if let [WireEndpoint::Junction(a), WireEndpoint::Junction(_)] = wire.endpoints()
                    && !anchored.contains(&a)
                    && let Some(&at) = sheet.junctions.get(&a)
                {
                    report.record(kind, || wire.id(), target, at);
                }
            }
        } else {
            routes.seal(meter).await;
            while let Some((id, (end, at))) = candidates.pop_first() {
                meter.visit().await;
                if !wired.contains(&end) && !contacts.contains(&(at.x_nm, at.y_nm)) && !routes.contains(at) {
                    report.record(
                        kind,
                        || if kind == ObjectKind::NetLabel { format!("net-label-{id}") } else { crate::schematic::symbol_id(id) },
                        target,
                        at,
                    );
                }
            }
        }
        loop {
            meter.visit().await;
            if !scratch.retire_one() {
                break;
            }
        }
    }
    RuleResult::ObjectFindings(report)
}
