//! Snapshot-only object rules. A poll evaluates at most one more object, endpoint,
//! or interval, so a desktop worker or browser frame can stop between work items.
use super::{ObjectFinding, ObjectFindingsReport, ObjectKind, RuleResult};
use crate::{Project, no_connect, schematic::{Point, WireEndpoint}};
use std::{collections::{BTreeMap, BTreeSet}, future::{Future, poll_fn}, task::{Context, Poll, Waker}};

async fn next_item() {
    let mut yielded = false;
    poll_fn(move |cx| {
        if yielded { Poll::Ready(()) } else { yielded = true; cx.waker().wake_by_ref(); Poll::Pending }
    }).await;
}

/// Synchronous commands drive exactly the same traversal as the frame-budgeted job.
pub(super) fn finish<T>(future: impl Future<Output=T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop { if let Poll::Ready(result) = future.as_mut().poll(&mut cx) { return result; } }
}

/// Exact contact with a closed horizontal/vertical segment; prefix maxima cover nested ranges.
#[derive(Default)]
pub(super) struct WireContacts {
    horizontal: BTreeMap<(i64, i64), i64>,
    vertical: BTreeMap<(i64, i64), i64>,
}

impl WireContacts {
    fn add(&mut self, a: Point, b: Point) {
        let mut insert = |horizontal, row, a: i64, b: i64| {
            let end = a.max(b);
            (if horizontal { &mut self.horizontal } else { &mut self.vertical }).entry((row,a.min(b))).and_modify(|old| *old = (*old).max(end)).or_insert(end);
        };
        if a.y_nm == b.y_nm {insert(true, a.y_nm, a.x_nm, b.x_nm);}
        if a.x_nm == b.x_nm {insert(false, a.x_nm, a.y_nm, b.y_nm);}
    }
    async fn add_path(&mut self, path: &[Point]) {
        if let Some(&first) = path.first() { self.add(first,first); }
        for pair in path.windows(2) { next_item().await; self.add(pair[0],pair[1]); }
    }
    async fn seal(&mut self) {
        for intervals in [&mut self.horizontal,&mut self.vertical] {
            let mut row = None;
            let mut end = i64::MIN;
            for (&(fixed,_),value) in intervals {
                next_item().await;
                if row != Some(fixed) { row = Some(fixed); end = i64::MIN; }
                end = end.max(*value); *value = end;
            }
        }
    }
    #[cfg(test)]
    pub(super) fn from_paths(paths: impl IntoIterator<Item=Vec<Point>>) -> Self {
        let mut index = Self::default();
        finish(async { for path in paths {index.add_path(&path).await;} index.seal().await; }); index
    }
    pub(super) fn contains(&self, at: Point) -> bool {
        let on_row = |intervals: &BTreeMap<(i64,i64), i64>, row, at| {
            intervals.range((row,i64::MIN)..=(row,at)).next_back().is_some_and(|(_, &end)| at <= end)
        };
        on_row(&self.horizontal, at.y_nm, at.x_nm) || on_row(&self.vertical, at.x_nm, at.y_nm)
    }
}

impl ObjectFindingsReport {
    fn record(&mut self, kind: ObjectKind, object: impl FnOnce()->String, sheet: crate::SheetTarget, at: Point) {
        self.total_findings += 1;
        if self.findings.len() == no_connect::MAX_FINDINGS { self.truncated = true; return; }
        let rule = match kind { ObjectKind::Wire => super::FLOATING_WIRE.id, ObjectKind::NetLabel => super::FLOATING_NET_LABEL.id, ObjectKind::PowerObject => super::FLOATING_POWER_OBJECT.id };
        let object = object();
        self.findings.push(ObjectFinding { key: format!("{rule}/{object}"), rule, severity: "warning", object, kind, sheet, at });
    }
}

pub(super) async fn evaluate(project: &Project, revision:u64, kind:ObjectKind) -> RuleResult {
    let mut report = ObjectFindingsReport { project: project.id(), revision, findings:Vec::new(), total_findings:0, truncated:false };
    if kind == ObjectKind::Wire {
        let graph = project.borrowed_electrical_connectivity();
        let mut anchored = BTreeSet::new();
        for i in 0..graph.nets.len() {
            next_item().await;
            if graph.has_electrical_connection(i) { for end in graph.endpoints(i) {next_item().await; anchored.insert(end);} }
        }
        for sheet in project.sheets() {
            next_item().await;
            let Some(view) = project.for_sheet(sheet.target) else {continue};
            for wire in view.wires() {
                next_item().await;
                let start = wire.endpoints()[0];
                if !anchored.contains(&start) {
                    // A floating network contains only junctions; no route expansion is needed.
                    let at = view.endpoint_position(start).unwrap_or(Point { x_nm:0, y_nm:0 });
                    report.record(kind, ||wire.id(), sheet.target, at);
                }
            }
        }
        return RuleResult::ObjectFindings(report);
    }
    for sheet in project.sheets() {
        next_item().await;
        let Some(view) = project.for_sheet(sheet.target) else {continue};
        if kind == ObjectKind::NetLabel && view.net_labels().is_empty() {continue;}
        // Identity order is independent of insertion order and of the index traversal below.
        let mut candidates = BTreeMap::new();
        if kind == ObjectKind::NetLabel {
            for label in view.net_labels() {
                next_item().await;
                if label.style.contact() {candidates.insert(label.id,(WireEndpoint::NetLabel(label.id),label.at));}
            }
        } else {
            for symbol in view.symbols() {
                next_item().await;
                if let Some(number) = symbol.definition.power_terminal()
                    && let Some(i) = symbol.unit_definition().pin_index(number)
                    && let (Some(&terminal),Some(&at)) = (symbol.terminals().get(i), symbol.pins().get(i)) {
                    candidates.insert(symbol.ordinal,(WireEndpoint::Terminal(terminal),at));
                }
            }
        }
        if candidates.is_empty() {continue;}
        let mut positions = BTreeMap::new();
        let mut contacts = BTreeSet::new();
        for symbol in view.symbols() {
            next_item().await;
            let contact = kind == ObjectKind::NetLabel || symbol.definition.power_terminal().is_none();
            for (terminal,at) in symbol.terminals().into_iter().zip(symbol.pins()) {
                next_item().await;
                positions.insert(WireEndpoint::Terminal(terminal),at);
                if contact {contacts.insert((at.x_nm,at.y_nm));}
            }
        }
        for (end,at) in view.hierarchy_endpoints() {
            next_item().await;
            positions.insert(end,at);
            if kind == ObjectKind::PowerObject || !matches!(end,WireEndpoint::NetLabel(_)) { contacts.insert((at.x_nm,at.y_nm)); }
        }
        for (id,at) in view.junctions() {next_item().await; positions.insert(WireEndpoint::Junction(id),at);}
        let mut wired = BTreeSet::new();
        let mut routes = WireContacts::default();
        for wire in view.wires() {
            next_item().await;
            let ends = wire.endpoints();
            wired.extend(ends);
            if let [Some(&from),Some(&to)] = ends.map(|end|positions.get(&end)) {
                routes.add_path(&crate::wire::wire_path(wire,from,to)).await;
            }
        }
        routes.seal().await;
        for (id,(end,at)) in candidates {
            next_item().await;
            if !wired.contains(&end) && !contacts.contains(&(at.x_nm,at.y_nm)) && !routes.contains(at) {
                report.record(kind, ||if kind == ObjectKind::NetLabel {format!("net-label-{id}")} else {format!("symbol-{id}")}, sheet.target, at);
            }
        }
    }
    RuleResult::ObjectFindings(report)
}
