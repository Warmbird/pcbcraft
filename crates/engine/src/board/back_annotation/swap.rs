//! Review one board-originated terminal exchange against an accepted schematic/PCB pair.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};

use serde_json::{Value, json};

#[cfg(any(test, target_arch = "wasm32"))]
pub mod worker;
use uuid::Uuid;

use super::super::{
    relations::RelationStage,
    update::{self, Baseline, NetState},
    view::BoardTarget,
    work::{Progress, Source, yield_unit},
};
use crate::{CommandError, Project, Session, persistence::DocumentsEncoder, schematic::WireEndpoint};

/// Preview an explicit pin or gate exchange for one placed footprint.
pub const PREVIEW_SWAP: &str = "pcb.preview_terminal_swap";
/// Accept the session's current terminal-swap preview as one edit.
pub const APPLY_SWAP: &str = "pcb.apply_terminal_swap";
/// Discard the addressed runtime terminal-swap preview.
pub const CANCEL_SWAP: &str = "pcb.cancel_terminal_swap";

/// The exact candidate that was reviewed, and the immutable input that authorizes it.
#[derive(Debug)]
pub(crate) struct CachedSwap {
    source: Source,
    token: Uuid,
    next: Arc<Project>,
    highest: u64,
}

/// Detached terminal-swap preparation and batched native document validation.
pub struct TerminalSwapJob {
    source: Source,
    candidate: Option<Candidate>,
    candidate_steps: usize,
    #[cfg(any(test, target_arch = "wasm32"))]
    browser: worker::Bridge,
    pending: Option<(PreparedTerminalSwap, DocumentsEncoder)>,
    result: Option<Result<PreparedTerminalSwap, CommandError>>,
    done: bool,
}

/// Opaque review candidate. Only its original, current session may install it.
pub struct PreparedTerminalSwap {
    plan: CachedSwap,
    request: Arc<()>,
    report: Value,
}

type Candidate = Pin<Box<dyn Future<Output = Result<PreparedTerminalSwap, CommandError>> + Send>>;
type Exchange<'a> = BTreeMap<&'a str, &'a str>;

struct SchematicSwap<'a> {
    component: u64,
    exchange: Exchange<'a>,
    units: Option<(&'a str, &'a str)>,
}

struct SwapPreconditions<'a> {
    id: &'a str,
    component: u64,
    part: &'a crate::PartInstance,
    accepted: &'a Baseline,
    package: &'a update::Package,
    kind: &'a str,
    from: &'a str,
    to: &'a str,
    allow_routed: bool,
    swap: SchematicSwap<'a>,
}

/// Validate O(1)/O(log N) eligibility preconditions before launching detached or browser work.
fn check_swap_preconditions<'a>(snapshot: &'a Project, board: BoardTarget, params: &'a Value) -> Result<SwapPreconditions<'a>, CommandError> {
    let id = params.get("footprint").and_then(Value::as_str).unwrap_or_default();
    let footprint =
        snapshot.board_view(board).and_then(|view| view.placement(id)).ok_or_else(|| CommandError::NotFound("unknown placed footprint".into()))?;
    let component = footprint
        .schematic_owner()
        .ok_or_else(|| CommandError::Unavailable("board-only footprints have no schematic part instance to swap".into()))?;
    let part = snapshot
        .components
        .get(&component)
        .filter(|_| snapshot.component_is_board_eligible(component))
        .ok_or_else(|| CommandError::Unavailable("the footprint is pending removal".into()))?;
    if !snapshot.board.teardrops.is_empty() {
        return Err(CommandError::Unavailable(crate::board::teardrop::UNSUPPORTED.into()));
    }
    let accepted = snapshot
        .board
        .baseline
        .as_deref()
        .ok_or_else(|| CommandError::Unavailable("initialize the board's accepted baseline before proposing a swap".into()))?;
    let package = accepted
        .components
        .get(&component)
        .and_then(|state| state.package.as_ref())
        .filter(|package| package.library.is_some())
        .ok_or_else(|| CommandError::Unavailable("the footprint needs an accepted pinned physical package".into()))?;
    accepted.validate_footprint(footprint).map_err(CommandError::InvalidParams)?;
    let kind = params.get("kind").and_then(Value::as_str).unwrap_or_default();
    let from = params.get("from").and_then(Value::as_str).unwrap_or_default();
    let to = params.get("to").and_then(Value::as_str).unwrap_or_default();
    let allow_routed = params.get("allow_routed").and_then(Value::as_bool).unwrap_or(false);
    let swap = match kind {
        "pin" => {
            part.definition.check_pin_swap(from, to).map_err(CommandError::InvalidParams)?;
            SchematicSwap { component, exchange: BTreeMap::from([(from, to), (to, from)]), units: None }
        }
        "gate" => {
            let (a, b) = part.definition.gate_swap_pair(from, to).map_err(CommandError::InvalidParams)?;
            let exchange = a
                .terminals
                .iter()
                .zip(&b.terminals)
                .filter(|(a, b)| a != b)
                .flat_map(|(a, b)| [(a.as_str(), b.as_str()), (b.as_str(), a.as_str())])
                .collect();
            SchematicSwap { component, exchange, units: Some((from, to)) }
        }
        _ => return Err(CommandError::InvalidParams("swap kind must be pin or gate".into())),
    };
    if swap.exchange.is_empty() || swap.exchange.keys().any(|key| package.mapping.get(*key).is_none_or(|pads| pads.pads().len() != 1)) {
        return Err(CommandError::Unavailable("a swap must exchange distinct terminals with one accepted pad each".into()));
    }
    Ok(SwapPreconditions { id, component, part, accepted, package, kind, from, to, allow_routed, swap })
}

impl Session {
    /// Build and validate the complete detached candidate before returning a review capability.
    /// Neither a successful preview nor a failed one changes authored state or forward review.
    pub(crate) fn preview_terminal_swap(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_terminal_swap(params)?;
        while !job.step(256) {}
        let review = job.take_result()?.ok_or_else(|| CommandError::Unavailable("terminal swap preparation did not complete".into()))?;
        self.install_terminal_swap_preview(review)
    }

    /// Capture the project and read authority without preparing an edit on the editor thread.
    pub fn prepare_terminal_swap(&mut self, params: &Value) -> Result<TerminalSwapJob, CommandError> {
        self.authorize_command(PREVIEW_SWAP)?;
        self.refuse_stale(PREVIEW_SWAP, params)?;
        self.validate_project_command(PREVIEW_SWAP, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = snapshot.resolve_board(params["board"].as_str())?;
        check_swap_preconditions(&snapshot, target, params)?;
        let effective = snapshot.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?.effective_rules();
        let source = Source {
            fill_authority: snapshot.fill_authority(),
            fill_slot_stamp: None,
            snapshot,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            target,
            effective,
        };
        let request = Arc::new(());
        self.swap_request = Some(request.clone());
        let candidate =
            Box::pin(TerminalSwapJob::prepare(source.clone(), request.clone(), params.clone(), self.defer_net_reconciliation, self.relation_stage));
        Ok(TerminalSwapJob {
            source,
            candidate: Some(candidate),
            candidate_steps: 0,
            #[cfg(any(test, target_arch = "wasm32"))]
            browser: worker::Bridge::new(request, params.clone(), self.defer_net_reconciliation, self.relation_stage),
            pending: None,
            result: None,
            done: false,
        })
    }

    /// Cache only a current completed review; no authored state or Undo history is touched.
    pub fn install_terminal_swap_preview(&mut self, review: PreparedTerminalSwap) -> Result<Value, CommandError> {
        if !review.plan.source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        if !self.swap_request.as_ref().is_some_and(|request| Arc::ptr_eq(request, &review.request)) {
            return Err(CommandError::Unavailable("a newer swap review replaced this request".into()));
        }
        self.swap_request = None;
        self.swap_plan = Some(review.plan);
        Ok(review.report)
    }
}

impl TerminalSwapJob {
    /// Immutable authority to use when scheduling and receiving this preview.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Identify the current phase without estimating its elapsed time.
    pub fn progress(&self) -> Progress {
        Progress {
            stage: if self.pending.is_some() { "Checking swap documents" } else { "Preparing terminal swap" },
            completed: if self.done { 7 } else { self.candidate_steps.min(6) },
            total: 7,
        }
    }

    /// Advance no more than one candidate phase, or encode a bounded batch of document records.
    /// Native queue cancellation is checked again on each phase boundary.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.done || budget == 0 {
            return self.done;
        }
        if let Some((_, encoder)) = &mut self.pending {
            self.result = match encoder.step(budget) {
                Ok(None) => return false,
                Ok(Some(_)) => self.pending.take().map(|(preview, _)| Ok(preview)),
                Err(error) => Some(Err(CommandError::InvalidParams(error))),
            };
        } else if let Some(candidate) = &mut self.candidate {
            self.candidate_steps += 1;
            match candidate.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                Poll::Pending => return false,
                Poll::Ready(result) => {
                    self.candidate = None;
                    match result {
                        Ok(preview) => {
                            let encoder = DocumentsEncoder::validate_save(preview.plan.next.clone());
                            self.pending = Some((preview, encoder));
                            return false;
                        }
                        Err(error) => self.result = Some(Err(error)),
                    }
                }
            }
        }
        self.pending = None;
        self.done = true;
        true
    }

    /// Take the result once; dropping the worker cannot alter the session.
    pub fn take_result(&mut self) -> Result<Option<PreparedTerminalSwap>, CommandError> {
        self.result.take().transpose()
    }

    /// Prepare the proposed schematic and board together before checking their saved documents.
    async fn prepare(
        source: Source,
        request: Arc<()>,
        params: Value,
        defer_net_reconciliation: bool,
        relation_stage: RelationStage,
    ) -> Result<PreparedTerminalSwap, CommandError> {
        let snapshot = &source.snapshot;
        let board = source.target();
        let SwapPreconditions { id, component, part, accepted, package, kind, from, to, allow_routed, swap } =
            check_swap_preconditions(snapshot, board, &params)?;
        let board_view = snapshot.board_view(board).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let placed = snapshot.board.footprint_for_part_instance(component);
        let direct_pads: BTreeSet<&str> = swap
            .exchange
            .keys()
            .filter_map(|&terminal| package.mapping.get(terminal).and_then(|pads| pads.pads().first()).map(String::as_str))
            .collect();
        let touched_jumpers: Vec<BTreeSet<&str>> = placed
            .and_then(|fp| snapshot.board.definition_for(fp))
            .map(|def| {
                super::super::pad_groups::jumper_components(&def.jumper_groups)
                    .into_iter()
                    .filter(|comp| comp.pads.iter().any(|pad| direct_pads.contains(*pad)))
                    .map(|comp| comp.pads)
                    .collect()
            })
            .unwrap_or_default();
        let checked_pads: BTreeSet<&str> = direct_pads.iter().copied().chain(touched_jumpers.iter().flatten().copied()).collect();
        let has_copper = !snapshot.board.tracks.is_empty()
            || !snapshot.board.vias.is_empty()
            || !snapshot.board.arcs.is_empty()
            || !snapshot.board.zones.is_empty();
        let (copper, touches_routed) = if has_copper {
            // Only fixed physical contacts survive the exchange. A ready pour belongs to the old
            // net assignments and is not present in the browser worker's decoded snapshot.
            let presentation = board_view.copper_presentation_with_fill(!snapshot.board.zones.is_empty(), None).map_err(CommandError::Unavailable)?;
            let copper = presentation.copper;
            let routed_islands: BTreeSet<usize> = copper.tracks.values().chain(copper.vias.values()).chain(copper.arcs.values()).copied().collect();
            let zone_nets: BTreeSet<Uuid> = snapshot.board.zones.iter().map(|zone| zone.net).collect();
            let mut island_footprints: BTreeMap<usize, BTreeSet<&str>> = BTreeMap::new();
            if !snapshot.board.zones.is_empty() {
                for ((fp, _), &island) in &copper.pads {
                    island_footprints.entry(island).or_default().insert(fp.as_str());
                }
            }
            let touches_routed = checked_pads.iter().any(|&pad| {
                let key = (id.to_owned(), pad.to_owned());
                let on_routed_island = copper
                    .pads
                    .get(&key)
                    .is_some_and(|island| routed_islands.contains(island) || island_footprints.get(island).is_some_and(|fps| fps.len() > 1));
                let on_zone_net = presentation.pad_nets.get(&key).is_some_and(|(net_id, _)| zone_nets.contains(net_id));
                on_routed_island || on_zone_net
            });
            (copper, touches_routed)
        } else {
            (super::super::track::Copper::default(), false)
        };
        if touches_routed && !allow_routed {
            return Err(CommandError::Unavailable("swap touches routed copper; pass allow_routed: true to include routed connections".into()));
        }
        yield_unit().await;
        // Group declarations compare primary types, but the placed part can select alternates.
        let active: BTreeMap<_, _> = part
            .definition
            .pins()
            .iter()
            .filter(|pin| swap.exchange.contains_key(pin.number.as_str()))
            .map(|pin| (pin.number.as_str(), snapshot.effective_pin(part, pin).1))
            .collect();
        if active.len() != swap.exchange.len() || swap.exchange.iter().any(|(a, b)| active.get(a) != active.get(b)) {
            return Err(CommandError::Unavailable("exchanged terminals must have matching active electrical types".into()));
        }
        // Imported projects can contain duplicate displayed references. They are not
        // correspondence keys, but must be unambiguous in the review before acceptance.
        let mut references = BTreeSet::new();
        for component in snapshot.components.values() {
            if !references.insert(component.reference()) {
                return Err(CommandError::Unavailable("resolve duplicate references before proposing a swap".into()));
            }
        }
        let choices = Baseline::current_choices(snapshot);
        let before = Baseline::proposed(snapshot, &choices, accepted.source.clone()).map_err(CommandError::InvalidParams)?;
        if !update::preview(accepted, &before).map_err(CommandError::InvalidParams)?.is_noop() {
            return Err(CommandError::Unavailable("resolve pending forward board changes before proposing a swap".into()));
        }
        yield_unit().await;
        let next = swap.schematic_candidate(snapshot)?;
        yield_unit().await;
        // The shared detached preparation finalizes board relation references after the
        // explicit anchor continuation. No review here can accept a staged loss or remap.
        let (mut next, highest) = Session::prepare_change_from_snapshot(
            Some(snapshot),
            source.revision(),
            defer_net_reconciliation,
            relation_stage,
            next,
            |next, _| next.remap_terminal_net_anchors(snapshot, component, &swap.exchange),
            |disclosure| disclosure.require_no_decisions(),
        )?;
        yield_unit().await;
        let mut after = Baseline::proposed(&next, &choices, accepted.source.clone()).map_err(CommandError::InvalidParams)?;
        if net_membership(&accepted.nets, Some(&swap)) != net_membership(&after.nets, None) {
            return Err(CommandError::Unavailable(
                "the schematic would not match the requested board swap; check its wire and label attachments".into(),
            ));
        }
        let mut aux_pad_rows = Vec::new();
        if !touched_jumpers.is_empty()
            && let Some(placed) = placed
        {
            let pad_terminals = placed.terminals_by_pad();
            let before_index = accepted.terminal_net_index();
            let after_index = after.terminal_net_index();
            for jumper_pads in &touched_jumpers {
                let mut before_nets = BTreeSet::new();
                let mut after_nets = BTreeSet::new();
                for &pad in jumper_pads {
                    if let Some(&term) = pad_terminals.get(pad) {
                        if let Some(&net) = before_index.get(&(component, term)) {
                            before_nets.insert(net);
                        }
                        if let Some(&net) = after_index.get(&(component, term)) {
                            after_nets.insert(net);
                        }
                    }
                }
                if after_nets.len() > 1 {
                    return Err(CommandError::Unavailable("swap would split an internal jumper across different nets".into()));
                }
                let before_net = (before_nets.len() == 1).then(|| before_nets.iter().next().and_then(|&n| accepted.net_name(n))).flatten();
                let after_net = (after_nets.len() == 1).then(|| after_nets.iter().next().and_then(|&n| after.net_name(n))).flatten();
                if before_net != after_net {
                    for &pad in jumper_pads {
                        if !direct_pads.contains(pad) {
                            aux_pad_rows.push(json!({"terminal":Value::Null,"pad":pad,"from_terminal":Value::Null,
                                "before_net":before_net,"after_net":after_net,
                                "before_no_connect":false,"after_no_connect":false}));
                        }
                    }
                }
            }
        }
        let old_names = net_labels(accepted, &swap);
        let new_names = net_labels(&after, &swap);
        let mut rows = swap
            .exchange
            .iter()
            .map(|(&a, &b)| {
                let pad = package.mapping.get(a).and_then(|pads| pads.pads().first());
                let before_no_connect = part.no_connects.contains_key(a);
                let after_no_connect = next.components.get(&component).is_some_and(|after_part| after_part.no_connects.contains_key(a));
                json!({"terminal":a,"pad":pad,"from_terminal":b,
                "before_net":old_names.get(a),"after_net":new_names.get(a),
                "before_no_connect":before_no_connect,"after_no_connect":after_no_connect})
            })
            .collect::<Vec<_>>();
        rows.extend(aux_pad_rows);
        let before_nets = affected_net_indices(accepted, &swap);
        let before_ratsnest = board_view.build_ratsnest::<true>(&copper, Some(&before_nets)).await.map_err(CommandError::Unavailable)?;
        yield_unit().await;
        after.source = update::capture_source_batched(Arc::new(next.clone())).await?;
        Arc::make_mut(&mut next.board).baseline = Some(Arc::new(after));
        let after_nets = next.board.baseline.as_deref().map(|baseline| affected_net_indices(baseline, &swap)).unwrap_or_default();
        let after_view = next.board_view(board).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let after_ratsnest = after_view.build_ratsnest::<true>(&copper, Some(&after_nets)).await.map_err(CommandError::Unavailable)?;
        let mut missing_map = BTreeMap::new();
        for missing in before_ratsnest.missing.iter().chain(&after_ratsnest.missing) {
            missing_map.entry((missing.terminal.component, missing.terminal.terminal.clone())).or_insert(missing.reason);
        }
        let missing_endpoints: Vec<Value> = missing_map
            .into_iter()
            .map(|((comp, term), reason)| {
                let part_instance = snapshot.components.get(&comp).map(|p| p.id()).unwrap_or_else(|| format!("component-{comp}"));
                let reference = snapshot.components.get(&comp).map(|p| p.reference());
                let reason = match reason {
                    super::super::ratsnest::MissingReason::Unplaced => "unplaced",
                    super::super::ratsnest::MissingReason::MissingMapping => "missing_mapping",
                    super::super::ratsnest::MissingReason::MissingPad => "missing_pad",
                };
                json!({"part_instance":part_instance,"reference":reference,"terminal":term,"reason":reason})
            })
            .collect();
        let length_estimate_partial = !missing_endpoints.is_empty();
        let total_length_nm = |ratsnest: &super::super::ratsnest::Ratsnest| -> i64 {
            ratsnest
                .lines
                .iter()
                .map(|line| super::super::placement_report::airwire_length_nm(line.from.position, line.to.position))
                .fold(0_i64, i64::saturating_add)
        };
        let before_length_nm = total_length_nm(&before_ratsnest);
        let after_length_nm = total_length_nm(&after_ratsnest);
        let estimated_length_saved_nm = before_length_nm.saturating_sub(after_length_nm);
        let next = Project::with_allocation_watermark(Arc::new(next), snapshot.numeric_id_high_water);
        let token = crate::fresh_id()?;
        let revision = source.revision();
        let report = json!({"revision":revision,"back_annotation_preview":{"board":board.board,"plan_token":token,"changes":[{
            "kind":kind,"part_instance":part.id(),"reference":part.reference(),"footprint":id,"from":from,"to":to,
            "before_length_nm":before_length_nm,"after_length_nm":after_length_nm,
            "estimated_length_saved_nm":estimated_length_saved_nm,"length_estimate_partial":length_estimate_partial,
            "missing_endpoints":missing_endpoints,"touches_routed_copper":touches_routed,"pads":rows
        }]}});
        let plan = CachedSwap { source, token, next, highest };
        Ok(PreparedTerminalSwap { plan, request, report })
    }
}

impl Session {
    /// Publish exactly the previewed candidate once; reject foreign, replaced and stale authority.
    pub(crate) fn apply_terminal_swap(&mut self, params: &Value) -> Result<(), CommandError> {
        self.publish_terminal_swap(params, || Ok(()))
    }

    /// Apply a reviewed swap on a live connection only after acquiring its commit grant.
    /// Cancellation precedes consumption of the token and leaves the project and history intact.
    pub fn apply_terminal_swap_with_commit<E: From<CommandError>>(
        &mut self,
        params: &Value,
        authorize: impl FnOnce() -> Result<(), E>,
    ) -> Result<u64, E> {
        self.authorize_command(APPLY_SWAP)?;
        self.refuse_stale(APPLY_SWAP, params)?;
        self.validate_project_command(APPLY_SWAP, params)?;
        self.publish_terminal_swap(params, authorize)?;
        self.report_committed(APPLY_SWAP, params);
        Ok(self.revision())
    }

    /// Check the saved proposal, then authorize and publish without intervening preparation.
    fn publish_terminal_swap<E: From<CommandError>>(&mut self, params: &Value, authorize: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let token = token(params)?;
        let matches =
            self.swap_plan.as_ref().is_some_and(|plan| plan.source.target() == target && plan.token == token && plan.source.is_current(self));
        let unavailable = || CommandError::Unavailable("unknown, replaced or stale terminal swap preview; preview again".into());
        if !matches {
            return Err(unavailable().into());
        }
        authorize()?;
        let plan = self.swap_plan.take().ok_or_else(unavailable)?;
        self.publish_change(plan.next, plan.highest);
        Ok(())
    }

    /// Cancel only the addressed preview. A different client's newer preview is untouched.
    pub(crate) fn cancel_terminal_swap(&mut self, params: &Value) -> Result<(), CommandError> {
        let token = token(params)?;
        if !self.swap_plan.as_ref().is_some_and(|plan| plan.token == token) {
            return Err(CommandError::Unavailable("unknown or replaced terminal swap preview".into()));
        }
        self.swap_plan = None;
        Ok(())
    }
}

impl SchematicSwap<'_> {
    /// Keep placement IDs and geometry; retarget explicit wire ends to the new logical roles.
    /// Reset graph caches before the caller validates the result against the physical proposal.
    fn schematic_candidate(&self, project: &Project) -> Result<Project, CommandError> {
        let mut next = project.clone();
        let mut gate_ordinals = [None; 2];
        let mut changed = false;
        for sheet in Arc::make_mut(&mut next.sheets) {
            let mut remap = BTreeMap::new();
            for (index, placement) in sheet.symbols.clone().iter().enumerate().filter(|(_, place)| place.component == self.component) {
                let mut replacement = placement.clone();
                if let Some((a, b)) = self.units {
                    let (target, role) = match placement.unit_id() {
                        unit if unit == a => (b, 0),
                        unit if unit == b => (a, 1),
                        _ => continue,
                    };
                    if let Some(slot) = gate_ordinals.get_mut(role) {
                        *slot = Some(placement.ordinal);
                    }
                    replacement.unit_index = placement
                        .definition
                        .units
                        .iter()
                        .position(|unit| unit.unit_id() == target)
                        .ok_or_else(|| CommandError::InvalidParams("swap group names an unknown symbol unit".into()))?;
                    target.clone_into(&mut replacement.unit);
                    if placement.unit_definition().drawing != replacement.unit_definition().drawing {
                        return Err(CommandError::Unavailable("gate roles must have matching body drawings".into()));
                    }
                    let targets: BTreeMap<_, _> = replacement.unit_definition().pins().iter().map(|pin| (pin.number.as_str(), pin)).collect();
                    for pin in placement.unit_definition().pins() {
                        let target_pin = self.exchange.get(pin.number.as_str()).copied().unwrap_or(&pin.number);
                        let Some(target) = targets.get(target_pin).filter(|target| target.offset == pin.offset) else {
                            return Err(CommandError::Unavailable("gate roles must have matching attachment positions".into()));
                        };
                        if target.appearance != pin.appearance {
                            return Err(CommandError::Unavailable("gate roles must have matching pin leads".into()));
                        }
                    }
                    if !placement.pin_slots.is_empty() {
                        let mut translated = BTreeMap::new();
                        for (logical, slot) in &placement.pin_slots {
                            let new_logical = self.exchange.get(logical.as_str()).copied().unwrap_or(logical.as_str());
                            let new_slot = self.exchange.get(slot.as_str()).copied().unwrap_or(slot.as_str());
                            placement
                                .definition
                                .check_pin_swap(new_logical, new_slot)
                                .map_err(|_| CommandError::Unavailable("pin-swapped gate roles must share pin swap groups".into()))?;
                            translated.insert(new_logical.to_owned(), new_slot.to_owned());
                        }
                        replacement.pin_slots = translated;
                    }
                } else {
                    let mut updated = placement.pin_slots.clone();
                    let mut swapped_here = false;
                    for (&logical, &target) in &self.exchange {
                        if placement.unit_definition().pin_index(logical).is_some() {
                            swapped_here = true;
                            let new_slot = placement.slot_pin(target).to_owned();
                            if new_slot == logical {
                                updated.remove(logical);
                            } else {
                                updated.insert(logical.to_owned(), new_slot);
                            }
                        }
                    }
                    if swapped_here {
                        replacement.pin_slots = updated;
                    }
                }
                let target_terminals = replacement.terminals();
                let targets: BTreeMap<_, _> = target_terminals.iter().map(|pin| (pin.number(), *pin)).collect();
                for terminal in placement.terminals() {
                    if let Some(&number) = self.exchange.get(terminal.number()) {
                        let target = targets
                            .get(number)
                            .copied()
                            .ok_or_else(|| CommandError::InvalidParams("the swap terminal is absent on the target drawing".into()))?;
                        remap.insert(terminal, target);
                    }
                }
                if self.units.is_some() || replacement.pin_slots != placement.pin_slots {
                    let slot = Arc::make_mut(&mut sheet.symbols)
                        .get_mut(index)
                        .ok_or_else(|| CommandError::InvalidParams("swap symbol drawing is out of range".into()))?;
                    *slot = replacement;
                }
            }
            if remap.is_empty() {
                continue;
            }
            let generated = sheet.generated_legs.iter().map(|leg| (leg.wire, leg)).collect::<BTreeMap<_, _>>();
            for (index, wire) in sheet.wires.clone().iter().enumerate() {
                let ends = wire.endpoints.map(|end| match end {
                    WireEndpoint::Terminal(pin) => WireEndpoint::Terminal(remap.get(&pin).copied().unwrap_or(pin)),
                    other => other,
                });
                if wire.endpoints != ends {
                    if generated.get(&wire.ordinal()).is_some_and(|leg| leg.matches(wire)) {
                        return Err(CommandError::Unavailable("remove generated wire attachments before exchanging their terminals".into()));
                    }
                    let wire = Arc::make_mut(&mut sheet.wires)
                        .get_mut(index)
                        .ok_or_else(|| CommandError::InvalidParams("swap wire is out of range".into()))?;
                    wire.endpoints = ends;
                    if wire.bends.is_none() {
                        wire.endpoints.sort_unstable();
                    }
                }
            }
            changed = true;
            sheet.connectivity = Arc::default();
        }
        if !changed {
            return Err(CommandError::Unavailable("place both swap members in the schematic before previewing".into()));
        }
        if let Some((a, b)) = self.units {
            let [Some(old_a), Some(old_b)] = gate_ordinals else {
                return Err(CommandError::Unavailable("place both swap members in the schematic before previewing".into()));
            };
            // The drawings keep their ordinals; the unit index follows their new roles.
            let units = Arc::make_mut(&mut next.units);
            units.insert((self.component, a.to_owned()), old_b);
            units.insert((self.component, b.to_owned()), old_a);
        }
        next.named_graph = Arc::default();
        if let Some(part) = Arc::make_mut(&mut next.components).get_mut(&self.component) {
            part.no_connects = std::mem::take(&mut part.no_connects)
                .into_iter()
                .map(|(pin, ty)| {
                    let pin = self.exchange.get(pin.as_str()).copied().unwrap_or(pin.as_str()).to_owned();
                    (pin, ty)
                })
                .collect();
        }
        Ok(next)
    }
}

/// Canonical physical membership, optionally permuted by the proposal. Generated display names
/// are presentation, but authored names must still follow their original electrical groups.
fn net_membership(nets: &[NetState], swap: Option<&SchematicSwap<'_>>) -> Vec<(Vec<update::TerminalKey>, Vec<String>)> {
    let mut groups = nets
        .iter()
        .map(|net| {
            let mut terminals = net.terminals.clone();
            if let Some(swap) = swap {
                for terminal in terminals.iter_mut().filter(|terminal| terminal.component == swap.component) {
                    if let Some(&target) = swap.exchange.get(terminal.terminal.as_str()) {
                        target.clone_into(&mut terminal.terminal);
                    }
                }
                terminals.sort_unstable();
            }
            (terminals, net.names.clone())
        })
        .collect::<Vec<_>>();
    groups.sort_unstable();
    groups
}

/// Accepted net indices containing any terminal exchanged by `swap`, in ascending order.
fn affected_net_indices(baseline: &Baseline, swap: &SchematicSwap<'_>) -> Vec<usize> {
    baseline
        .nets
        .iter()
        .enumerate()
        .filter(|(_, net)| net.terminals.iter().any(|t| t.component == swap.component && swap.exchange.contains_key(t.terminal.as_str())))
        .map(|(index, _)| index)
        .collect()
}

/// Index the addressed pads in one scan; absent groups are unconnected.
fn net_labels<'a>(baseline: &'a Baseline, swap: &SchematicSwap<'_>) -> BTreeMap<&'a str, String> {
    let mut labels = BTreeMap::new();
    for (index, net) in baseline.nets.iter().enumerate() {
        let mut terminals = net
            .terminals
            .iter()
            .filter(|terminal| terminal.component == swap.component && swap.exchange.contains_key(terminal.terminal.as_str()))
            .peekable();
        if terminals.peek().is_some()
            && let Some(label) = baseline.net_name(index)
        {
            labels.extend(terminals.map(|terminal| (terminal.terminal.as_str(), label.clone())));
        }
    }
    labels
}

/// Parse only an opaque capability, not a project or board identity.
fn token(params: &Value) -> Result<Uuid, CommandError> {
    params
        .get("plan_token")
        .and_then(Value::as_str)
        .and_then(crate::parse_swap_token)
        .ok_or_else(|| CommandError::InvalidParams("invalid terminal swap plan token".into()))
}

#[cfg(test)]
mod tests;
