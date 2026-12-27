//! One live, read-only projection per inspect or edit, shared by every branch in the request.
use super::{NetBranch, PadRef, Refusal};
use crate::{
    CommandError, Project, Session,
    board::{Pad, route_length::signal_path::persistent_nets, view::BoardView},
    nets::State,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// As in electrical intent, each descendant counts a given lineage source only once.
pub(super) fn split_counts(project: &Project) -> BTreeMap<Uuid, u32> {
    let mut counts = BTreeMap::new();
    for record in project.net_registry.records.iter() {
        for net in record.lineage.iter().filter_map(|source| source.net).collect::<BTreeSet<_>>() {
            *counts.entry(net).or_default() += 1;
        }
    }
    counts
}

/// Imported local nets have stable numeric IDs, not registry anchors.
pub(super) fn local_ids(project: &Project) -> BTreeMap<usize, Uuid> {
    project.board_target().map(|target| project.board.local_nets.branch_ids(target.board)).unwrap_or_default()
}

struct LivePad {
    pad: Pad,
    reference: String,
    actual: Option<Uuid>,
    assigned: bool,
}

pub(super) struct Membership {
    pads: BTreeMap<PadRef, LivePad>,
    names: BTreeMap<Uuid, String>,
    locals: BTreeSet<Uuid>,
    splits: BTreeMap<Uuid, u32>,
}

impl Membership {
    /// Use accepted board membership and exact whole-net correspondence, never label matching.
    pub(super) fn new(view: BoardView<'_>) -> Self {
        let project = view.project();
        let mut nets = persistent_nets(project, &view.net_counterparts());
        let local = local_ids(project);
        let locals = local.values().copied().collect();
        nets.extend(local);
        let names = nets.iter().filter_map(|(&idx, &id)| Some((id, view.net_membership_name(idx)?))).collect();
        let mut pads = BTreeMap::new();
        for placed in view.footprints_for_copper() {
            for item in placed.pads {
                let Some(pad) = Pad::parse(&placed.id, &item.number) else { continue };
                let actual = item.net_membership.and_then(|idx| nets.get(&idx).copied());
                pads.insert(pad.into(), LivePad { pad, reference: placed.reference.to_string(), actual, assigned: item.net_membership.is_some() });
            }
        }
        Self { pads, names, locals, splits: split_counts(project) }
    }

    /// Retired registry entries are historical, even when their former pads happen to coincide.
    fn status(&self, project: &Project, net: Uuid) -> Result<(), Refusal> {
        if self.locals.contains(&net) {
            return Ok(());
        }
        match project.net_registry.canonical_record(net).map(|r| &r.state) {
            Some(State::Active {}) => Ok(()),
            Some(_) => Err(Refusal::NetInactive),
            None => Err(Refusal::UnknownNet),
        }
    }

    /// Distinguish a vanished pad, a pad with no assignment and an assignment to a different net.
    pub(super) fn check(&self, address: PadRef, net: Uuid) -> Result<(), Refusal> {
        let pad = self.pads.get(&address).ok_or(Refusal::PadMissing)?;
        if !pad.assigned {
            return Err(Refusal::PadUnassigned);
        }
        if pad.actual != Some(net) {
            return Err(Refusal::PadWrongNet);
        }
        Ok(())
    }

    /// Persistent net UUID currently assigned to `address`, if any.
    pub(super) fn pad_net(&self, address: PadRef) -> Option<Uuid> {
        self.pads.get(&address).and_then(|live| live.actual)
    }

    /// Whether `address` exists on the current board snapshot.
    pub(super) fn pad_exists(&self, address: PadRef) -> bool {
        self.pads.contains_key(&address)
    }

    /// Current review reasons for one stored branch without building JSON pad descriptions.
    pub(super) fn review_reasons(&self, project: &Project, row: &NetBranch) -> Vec<Value> {
        let mut reasons = Vec::new();
        if self.status(project, row.net).is_err() {
            reasons.push(json!({"kind":"NetInactive"}));
        }
        let splits = self.splits.get(&row.net).copied().unwrap_or_default();
        if row.net_splits_seen != splits {
            reasons.push(json!({"kind":"NetSplit","net_splits":splits}));
        }
        for &pad in &row.pads {
            if let Err(error) = self.check(pad, row.net) {
                let kind = match error {
                    Refusal::PadMissing => "PadMissing",
                    Refusal::PadUnassigned => "PadUnassigned",
                    _ => "PadNetChanged",
                };
                let actual_net = self.pads.get(&pad).and_then(|live| live.actual);
                reasons.push(json!({"kind":kind,"pad":pad,"actual_net":actual_net}));
            }
        }
        reasons
    }

    /// Only an explicit create/update may confirm the current lineage, after checking all pads.
    pub(super) fn confirm(&self, view: BoardView<'_>, row: &mut NetBranch) -> Result<(), Refusal> {
        let project = view.project();
        self.status(project, row.net)?;
        for &pad in &row.pads {
            self.check(pad, row.net)?;
        }
        let classes = view.net_class_ids(row.net);
        let rules =
            project.resolve_net_classes_with_rules(&classes, Some(view.target), Some(&view.effective_rules())).map_err(|_| Refusal::InvalidRecord)?;
        row.sizes(Some(&rules))?;
        row.net_splits_seen = self.splits.get(&row.net).copied().unwrap_or_default();
        Ok(())
    }

    /// Project human-facing names only for returned pads. Unmapped and board-only pads have no pin name.
    fn describe(&self, project: &Project, address: PadRef) -> Value {
        let actual = self.pads.get(&address);
        let pin_name = actual.and_then(|live| {
            let (owner, terminal) = project.board.component_pin_for(live.pad)?;
            let part = project.components.get(&owner)?;
            let index = part.definition.pin_index(terminal)?;
            project.effective_pin(part, &part.definition.pins()[index]).0
        });
        let mut pad = json!(address);
        pad["reference"] = json!(actual.map(|live| &live.reference));
        pad["pin_name"] = json!(pin_name);
        pad["actual_net"] = json!(actual.and_then(|live| live.actual));
        pad
    }

    /// Report independent net and pad failures together, in canonical pad order.
    fn inspect(&self, view: BoardView<'_>, row: &NetBranch, include_resolution: bool) -> Value {
        let project = view.project();
        let mut result = json!(row);
        result["net_name"] = json!(self.names.get(&row.net));
        let reasons = self.review_reasons(project, row);
        result["pads"] = row.pads.iter().map(|&pad| self.describe(project, pad)).collect();
        result["health"] = json!(if reasons.is_empty() { "active" } else { "needs_review" });
        result["review_reasons"] = json!(reasons);
        if include_resolution {
            result["resolution"] = json!(super::resolve::resolve_branch_with_reasons(view, row, reasons, None));
        }
        result
    }
}

impl Session {
    /// Read a board snapshot without promoting derived nets, repairing records or advancing history.
    pub(crate) fn inspect_net_branches(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params["board"].as_str())?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let filter = params["net"].as_str().and_then(|text| Uuid::parse_str(text).ok());
        let include_resolution = params["resolve"] == true;
        let membership = Membership::new(view);
        let rows = project.board.net_branches.iter().filter(|row| filter.is_none_or(|net| net == row.net));
        let mut covered = BTreeSet::new();
        let branches: Vec<_> = rows
            .map(|row| {
                covered.extend(row.pads.iter().map(|&pad| (row.net, pad)));
                membership.inspect(view, row, include_resolution)
            })
            .collect();
        let mut reply = json!({"revision":self.revision(),"board":target.board});
        reply["net_branches"] = Value::Array(branches);
        if params["include_uncovered_pads"] == true {
            reply["uncovered_pads"] = membership
                .pads
                .iter()
                .filter_map(|(&address, live)| {
                    let net = live.actual?;
                    (filter.is_none_or(|id| id == net) && !covered.contains(&(net, address))).then(|| membership.describe(project, address))
                })
                .collect();
        }
        Ok(reply)
    }
}
