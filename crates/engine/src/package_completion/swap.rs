//! Exchange two occupied slots without moving their drawings or editing an accepted PCB.

use super::{Move, PinMapError, pin_map, transfer_drawings};
use crate::{CommandError, Project, SWAP_UNITS, Session, SymbolPlacement, part_groups::part_instance_key};
use serde_json::{Value, json};
use uuid::Uuid;

/// Swap Units has no relation review, so it cannot accept a relation loss or remap.
const WOULD_LOSE: &str = "Swap Units would lose board relation references. \
    Delete the relations listed in the details, swap the units, then add them again.";
const REMAP_REQUIRED: &str = "Swap Units changes references that board relations pin. \
    Delete the relations listed in the details, swap the units, then add them again.";

/// A component address embeds the number in a string, so JSON Schema's `maximum` cannot bound it.
/// Accept shorter positive decimals, or full-width decimals whose first differing digit is smaller.
fn component_pattern() -> String {
    let max = crate::MAX_OBJECT_ID.to_string();
    let mut ranges = vec![format!("[1-9][0-9]{{0,{}}}", max.len() - 2)];
    for (i, digit) in max.bytes().enumerate() {
        let low = if i == 0 { b'1' } else { b'0' };
        if digit > low {
            let prefix = &max[..i];
            let remaining = max.len() - i - 1;
            ranges.push(format!("{prefix}[{}-{}][0-9]{{{remaining}}}", char::from(low), char::from(digit - 1)));
        }
    }
    ranges.push(max);
    format!(r"^component-(?:{})(?![\s\S])", ranges.join("|"))
}

/// Describe the two required values of an occupied-slot address.
pub(crate) fn target_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["part_instance","unit"],
        "properties":{"part_instance":{"type":"string","pattern":component_pattern()},
                      "unit":{"type":"string","maxLength":64,"pattern":r"^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?![\s\S])"}}})
}

/// Accept only an existing address shape and a native unit token, not display references.
pub(crate) fn valid_target(value: &Value) -> bool {
    value.as_object().is_some_and(|o| {
        o.len() == 2
            && o.get("part_instance").and_then(Value::as_str).and_then(part_instance_key).is_some()
            && o.get("unit").and_then(Value::as_str).is_some_and(crate::board::definition::valid_id)
    })
}

/// Resolve the current occupied slot by owner and unit, regardless of its sheet.
fn placed_unit<'a>(project: &'a Project, target: &Value) -> Result<(Uuid, &'a SymbolPlacement), CommandError> {
    let not_found = || CommandError::NotFound(format!("No placed unit at {} / {}.", target["part_instance"], target["unit"]));
    let owner = target["part_instance"].as_str().and_then(part_instance_key).ok_or_else(not_found)?;
    let unit = target["unit"].as_str().ok_or_else(not_found)?;
    let ordinal = project.units.get(&(owner, unit.to_owned())).ok_or_else(not_found)?;
    project
        .sheets
        .iter()
        .find_map(|sheet| sheet.symbols.iter().find(|symbol| symbol.ordinal == *ordinal).map(|symbol| (sheet.sheet_id, symbol)))
        .ok_or_else(not_found)
}

/// An immutable preparation input, detached from history, views and live request ownership.
pub struct UnitSwapJob {
    session: Session,
    params: Value,
}

/// A proven exchange, adoptable only by the same session at the exact captured snapshot.
#[derive(Debug)]
pub struct PreparedUnitSwap {
    authority: std::sync::Arc<()>,
    before: std::sync::Arc<Project>,
    revision: u64,
    params: Value,
    candidate: Project,
    highest: u64,
    changes: Vec<Value>,
}

impl PreparedUnitSwap {
    /// The exact two transfers computed during preparation, before any history changes.
    pub fn changes(&self) -> &[Value] {
        &self.changes
    }
}

impl Project {
    /// Bound the work admitted by the single-threaded browser editor before doing a full graph
    /// rebuild: cap top-level work first, then pin incidence; defer named/hierarchical and heavy
    /// physical projects to the desktop worker rather than blocking the browser event loop.
    pub fn fits_browser_unit_swap_budget(&self) -> bool {
        const MAX_DRAWINGS: usize = 256;
        const MAX_PINS: usize = 1024;
        let board = &self.board;
        if self.units.len() > MAX_DRAWINGS
            || self.components.len() > MAX_DRAWINGS
            || board.footprints().len() > MAX_DRAWINGS
            || board.tracks.len() + board.vias.len() + board.arcs.len() > MAX_DRAWINGS
            || !board.zones.is_empty()
            || self.net_registry.records.len() > MAX_DRAWINGS
        {
            return false;
        }
        let mut work = 0;
        let mut pins = 0;
        for sheet in self.sheets.iter() {
            if !sheet.labels.is_empty() || !sheet.net_labels.is_empty() || !sheet.subsheets.is_empty() {
                return false;
            }
            work += sheet.wires.len() + sheet.junctions.len() + sheet.generated_legs.len();
            if work > MAX_DRAWINGS {
                return false;
            }
            for symbol in sheet.symbols.iter() {
                pins += symbol.unit_definition().pins().len();
                if pins > MAX_PINS {
                    return false;
                }
            }
        }
        true
    }
}

impl UnitSwapJob {
    /// Run the complete detached electrical and transaction checks without publishing anything.
    pub fn prepare(self) -> Result<PreparedUnitSwap, CommandError> {
        let Self { session, params } = self;
        let (candidate, highest, changes) = session.prepare_swap_candidate(&params)?;
        let before = session.project.ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        Ok(PreparedUnitSwap { authority: session.clearance_identity, before, revision: session.revision, params, candidate, highest, changes })
    }
}

impl Session {
    /// Validate the command and retain its exact immutable source. Capturing copies no project data.
    /// A read-only session refuses before reading the request, as `execute` and `apply` do.
    pub fn unit_swap_job(&self, params: &Value) -> Result<UnitSwapJob, CommandError> {
        self.authorize_command(SWAP_UNITS)?;
        self.refuse_stale(SWAP_UNITS, params)?;
        self.validate_project_command(SWAP_UNITS, params)?;
        self.check_revision(params)?;
        self.open_project()?;
        let snapshot = self.project.clone();
        Ok(UnitSwapJob {
            session: Session {
                scope: self.scope,
                clearance_identity: self.clearance_identity.clone(),
                clearance_cache: Default::default(),
                pair_document_budget: std::sync::Mutex::new(None),
                libraries: self.libraries.clone(),
                project: snapshot,
                undo: Vec::new(),
                redo: Vec::new(),
                local_history_step: None,
                revision: self.revision,
                history_root_revision: self.history_root_revision,
                update_plan: None,
                relation_stage: self.relation_stage,
                relation_capture: None,
                setup_preview: None,
                annotation_preview: None,
                erc: None,
                defer_net_reconciliation: self.defer_net_reconciliation,
                observer: None,
                plane_review_identity: Default::default(),
                relocated_net_anchors: Default::default(),
                wire_lineage: None,
                net_names_lost: Vec::new(),
                model_refusals: Default::default(),
                model_notices: Default::default(),
                model_reads: Default::default(),
            },
            params: params.clone(),
        })
    }

    /// Publish once or return the preview; a stale or foreign result is never adopted.
    pub fn finish_unit_swap(&mut self, mut ready: PreparedUnitSwap, apply: bool) -> Result<Value, CommandError> {
        use std::sync::Arc;
        self.authorize_command(SWAP_UNITS)?;
        if self.revision != ready.revision
            || !Arc::ptr_eq(&self.clearance_identity, &ready.authority)
            || !self.project.as_ref().is_some_and(|p| Arc::ptr_eq(p, &ready.before))
        {
            return Err(CommandError::StaleRevision { current: self.revision });
        }
        if apply {
            ready.params["dry_run"] = json!(false);
            let candidate = self.retain_allocation_watermark(Arc::new(ready.candidate));
            self.publish_change(candidate, ready.highest);
            self.report_committed(SWAP_UNITS, &ready.params);
        }
        Ok(json!({"revision":self.revision(),"changes":ready.changes}))
    }

    /// Dry run and Apply pass through the same candidate validation and connectivity proof.
    pub(crate) fn swap_units(&mut self, params: &Value) -> Result<Value, CommandError> {
        let prepared = self.unit_swap_job(params)?.prepare()?;
        self.finish_unit_swap(prepared, params["dry_run"].as_bool() != Some(true))
    }

    /// Prove ownership, terminal intent and net correspondence before proposing a replacement snapshot.
    fn prepare_swap_candidate(&self, params: &Value) -> Result<(Project, u64, Vec<Value>), CommandError> {
        let before = self.open_project()?;
        let (a_sheet, a) = placed_unit(before, &params["a"])?;
        let (b_sheet, b) = placed_unit(before, &params["b"])?;
        let invalid = |text: &str| CommandError::InvalidParams(text.into());
        if a.component != b.component || a.unit_index == b.unit_index {
            return Err(invalid("Select two different units of the same part instance."));
        }
        if a.definition.units().len() < 2 || a.definition != b.definition {
            return Err(invalid("Both units must use the same pinned multi-unit symbol definition and revision."));
        }
        let group = &a.unit_definition().swap_group;
        if group.is_none() || group != &b.unit_definition().swap_group {
            return Err(invalid("The selected units must explicitly declare the same swap group."));
        }
        let map_error = |error| match error {
            PinMapError::Mismatch => invalid("The selected units do not have equivalent pin roles and geometry."),
            PinMapError::SharedTerminal(pin) => {
                CommandError::InvalidParams(format!("Shared terminal {pin} appears on another unit and cannot be renumbered by swapping."))
            }
        };
        let a_pins = pin_map(a, b.unit_index).map_err(map_error)?;
        let b_pins = pin_map(b, a.unit_index).map_err(map_error)?;
        let graph = before.electrical_connectivity();
        for symbol in [a, b] {
            let part = before.components.get(&symbol.component).ok_or_else(|| CommandError::NotFound("unknown part instance".into()))?;
            if part.designator_locked() {
                return Err(CommandError::InvalidParams(format!("The designator {} is locked; all its units are protected.", part.reference())));
            }
            for terminal in symbol.terminals() {
                let number = terminal.number();
                if part.no_connects.contains_key(number) {
                    return Err(invalid("A selected unit has a no-connect mark; resolve its terminal intent before swapping."));
                }
                if before.pin_functions.owner(symbol.component).is_some_and(|choices| choices.contains_key(number)) {
                    return Err(invalid("A selected unit has a selected alternate pin function; clear it before swapping."));
                }
                let shared = symbol.definition.units().iter().filter(|unit| unit.pins().iter().any(|pin| pin.number == number)).nth(1).is_some();
                if shared && graph.net_index_for(terminal).is_some() {
                    return Err(invalid("A selected unit has a connected shared terminal; its physical pin must stay with its current owner."));
                }
            }
            if before.board.footprints().iter().any(|footprint| footprint.component == symbol.component)
                && !before.board.baseline.as_ref().is_some_and(|baseline| baseline.components.contains_key(&symbol.component))
            {
                return Err(invalid("Initialize the board update baseline before swapping units with placed footprints."));
            }
        }
        let moves = [
            Move { symbol: a, sheet: a_sheet, target: b.component, slot: b.unit_index, pins: a_pins },
            Move { symbol: b, sheet: b_sheet, target: a.component, slot: a.unit_index, pins: b_pins },
        ];
        let assignment = before.package_assignments().get(&a.component);
        let pads = |number: &str| assignment.and_then(|package| package.mapping.get(number)).map(|ids| ids.pads()).unwrap_or_default();
        let changes = moves
            .iter()
            .map(|change| {
                let mut report = change.report();
                report["pad_changes"] = Value::Array(change.pins.iter().filter(|(from, to)| from != to).map(|(from, to)| {
                json!({"from_pin":from.number(),"to_pin":to.number(),"from_pads":pads(from.number()),"to_pads":pads(to.number())})
            }).collect());
                report
            })
            .collect();
        let (candidate, terminals) = transfer_drawings(before, &moves);
        let (candidate, highest) = Session::prepare_change_from_snapshot(
            self.project.as_ref(),
            self.revision,
            self.defer_net_reconciliation,
            self.relation_stage,
            candidate,
            |next, _| next.rekey_nets(before, &terminals, "Swap Units"),
            |disclosure| disclosure.refuse_decisions(WOULD_LOSE, REMAP_REQUIRED),
        )?;
        Ok((candidate, highest, changes))
    }
}
