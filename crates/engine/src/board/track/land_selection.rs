//! Change only the unused-land policy, retaining each selected object's authored geometry.
use super::*;
use crate::board::{
    fill::{Fill, FillObservation, compute_cancellable},
    padstack::{
        UnconnectedInner, ViaUnconnectedInner,
        inner_lands::{InnerLandResolution, Pin},
    },
};
use std::sync::Arc;

type ResolvedPours = (Option<Arc<Fill>>, Option<Arc<Fill>>);

/// Resolve before and candidate fills under one captured pour authority without mutating live fill.
fn resolve_pour(before: BoardView<'_>, after: BoardView<'_>, same_board: bool, fill_authority: &Arc<()>) -> Result<ResolvedPours, CommandError> {
    let target = before.target;
    let project = before.project();
    let (observed_authority, observation) = before.observe_zone_fill();
    if !Arc::ptr_eq(&observed_authority, fill_authority) {
        return Err(CommandError::Unavailable("Copper fill changed during this edit.".into()));
    }
    let pour_error = |message: String| CommandError::Unavailable(format!("Copper zones could not be poured: {message}"));
    let (before_fill, after_fill, ready_stamp) = match observation {
        FillObservation::Suppressed => (None, None, None),
        FillObservation::Failed { message, .. } => return Err(pour_error(message)),
        FillObservation::Ready { stamp, fill } => {
            let after_fill = if after.zones().is_empty() {
                None
            } else if same_board {
                Some(fill.clone())
            } else {
                Some(compute_cancellable(after, None, &mut |_| {}).map_err(pour_error)?)
            };
            (Some(fill), after_fill, Some(stamp))
        }
        FillObservation::Pending => {
            if before.zones().is_empty() {
                (None, None, None)
            } else {
                let before_fill = compute_cancellable(before, None, &mut |_| {}).map_err(pour_error)?;
                let after_fill = if same_board { before_fill.clone() } else { compute_cancellable(after, None, &mut |_| {}).map_err(pour_error)? };
                (Some(before_fill), Some(after_fill), None)
            }
        }
    };
    let (current_authority, current_observation) = before.observe_zone_fill();
    if !Arc::ptr_eq(&current_authority, fill_authority)
        || ready_stamp.as_ref().is_some_and(|stamp| !project.fill_source_current(target, fill_authority, Some(stamp)))
    {
        return Err(CommandError::Unavailable("Copper fill changed during this edit.".into()));
    }
    if let FillObservation::Failed { message, .. } = current_observation {
        return Err(pour_error(message));
    }
    Ok((before_fill, after_fill))
}

/// A replacement can also set `unconnected_lands`. Compare the resolved candidates just as
/// for a policy-only edit, including when the replacement changes the static land overrides.
pub(super) fn protect_replacement(project: &Project, next: &Project, selected: &BTreeSet<Uuid>, authority: &Arc<()>) -> Result<(), CommandError> {
    let target = project.board_target().ok_or_else(|| CommandError::InvalidParams("Open a board first".into()))?;
    let before = project.board_view(target).ok_or_else(|| CommandError::InvalidParams("Board unavailable".into()))?;
    let after = next.board_view(target).ok_or_else(|| CommandError::InvalidParams("Board unavailable".into()))?;
    let (before_fill, after_fill) = resolve_pour(before, after, false, authority)?;
    let _before = before.pin_inner_lands_with_fill(before_fill.as_deref());
    let _after = after.pin_inner_lands_with_fill(after_fill.as_deref());
    if via_edit_loses_contact(before, after, selected) {
        return Err(CommandError::InvalidParams("The edit would disconnect existing copper".into()));
    }
    Ok(())
}

pub(super) fn edit(project: &Project, params: &Value, selected: &BTreeSet<Uuid>, fill_authority: &Arc<()>) -> Result<(Project, Value), CommandError> {
    let invalid = |message: &str| CommandError::InvalidParams(message.into());
    let target = project.board_target().ok_or_else(|| invalid("Open a board first"))?;
    let before = project.board_view(target).ok_or_else(|| invalid("Board unavailable"))?;
    let pads = params["pads"].as_array().map_or(&[][..], Vec::as_slice);
    if selected.is_empty() && pads.is_empty() {
        return Err(invalid("Select vias, plated pads or both"));
    }
    if params.get("pad_stack").is_some() {
        return Err(invalid("Specify either unconnected_lands or a replacement pad_stack"));
    }
    let remove = match params.get("unconnected_lands").and_then(Value::as_str) {
        Some("remove") => true,
        Some("keep") => false,
        _ => return Err(invalid("unconnected_lands must be \"keep\" or \"remove\"")),
    };
    let mut next = project.clone();
    let board = Arc::make_mut(&mut next.board);
    for via in board.vias.iter_mut().filter(|via| selected.contains(&via.id)) {
        via.pad_stack.get_or_insert_with(Default::default).unconnected_inner =
            Some(if remove { ViaUnconnectedInner::None } else { ViaUnconnectedInner::Same });
    }
    let mut selected_pads = BTreeSet::new();
    for address in pads {
        let id = address["footprint"].as_str().unwrap_or_default();
        let number = address["pad"].as_str().unwrap_or_default();
        let properties = before.pad_properties(id, number).ok_or_else(|| invalid("Unknown plated pad"))?;
        let placed = before.placement(id).ok_or_else(|| invalid("Unknown footprint"))?;
        crate::board::transform::require_unlocked_placements(project, [Some(placed)])?;
        let mut default = properties.default.clone();
        default.process = None;
        default.finished_hole = None;
        let mut pad = properties.effective.clone();
        if pad.drill_nm.is_none() {
            return Err(invalid("Only plated through-hole pads support unused lands"));
        }
        if let Some(geometry) = pad.opposite_copper.take() {
            use crate::board::padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand};
            let land = OffsetLand { geometry: *geometry, offset: Point { x_nm: 0, y_nm: 0 } };
            pad.pad_stack
                .get_or_insert_with(Default::default)
                .copper
                .push(CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Shape { land } });
        }
        pad.process = None;
        pad.finished_hole = None;
        pad.pad_stack.get_or_insert_with(Default::default).unconnected_inner =
            Some(if remove { UnconnectedInner::None } else { UnconnectedInner::Same });
        let index = board.footprints.binary_search_by_key(&placed.id, |fp| fp.id).map_err(|_| invalid("Unknown footprint"))?;
        let overrides = &mut board.footprints[index].pad_overrides;
        if pad == default {
            if overrides.remove(number).is_some() {
                board.pad_override_format = true;
            }
        } else {
            overrides.insert(number.into(), pad);
            board.pad_override_format = true;
        }
        selected_pads.insert((id, number));
    }
    validate(project, &mut board.tracks, &mut board.vias).map_err(CommandError::InvalidParams)?;
    crate::board::padstack::validate_board(board).map_err(CommandError::InvalidParams)?;
    protect_locked(project, &next)?;
    let same_board = next.board == project.board;
    let after = next.board_view(target).ok_or_else(|| invalid("Board unavailable"))?;
    let (before_fill, after_fill) = resolve_pour(before, after, same_board, fill_authority)?;
    let order = after.copper_order();
    let old = InnerLandResolution::for_inspection_with_fill(before, before_fill.as_ref());
    let new = InnerLandResolution::for_inspection_with_fill(after, after_fill.as_ref());
    let mut layers = Vec::new();
    for &layer in order.iter().skip(1).take(order.len().saturating_sub(2)) {
        let mut removed = 0usize;
        let mut restored = 0usize;
        let mut count = |a: bool, b: bool| {
            removed += usize::from(a && !b);
            restored += usize::from(!a && b);
        };
        for (a, b) in before.vias().iter().zip(after.vias()).filter(|(v, _)| selected.contains(&v.id)) {
            count(old.via_copper_diameter_on(a, &order, layer).is_some(), new.via_copper_diameter_on(b, &order, layer).is_some());
        }
        for &(id, number) in &selected_pads {
            let present = |resolved: &InnerLandResolution| {
                resolved.pad_layers(id, number).is_some_and(|entries| entries.iter().any(|e| e.layer == layer && e.land.is_some()))
            };
            count(present(&old), present(&new));
        }
        layers.push(json!({"layer": layer, "removed": removed, "restored": restored}));
    }
    let _pin_before = Pin::new(before, Some(&old));
    let _pin_after = Pin::new(after, Some(&new));
    if via_edit_loses_contact(before, after, selected) {
        return Err(invalid("The edit would disconnect existing copper"));
    }
    for &(id, number) in &selected_pads {
        if pad_edit_loses_contact(before, after, id, number) {
            return Err(invalid("The edit would disconnect existing copper"));
        }
        if let Some(join) = short_for_pad_edit(&next, id, number).map_err(CommandError::InvalidParams)? {
            return Err(join.refuse(|a, b| format!("The edit would connect nets {a} and {b}"), &Default::default()));
        }
    }
    Ok((next, json!({"land_changes": layers, "dry_run": params["dry_run"].as_bool().unwrap_or(false)})))
}
