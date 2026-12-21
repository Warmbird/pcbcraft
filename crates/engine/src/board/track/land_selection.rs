//! Change only the unused-land policy, retaining each selected object's authored geometry.
use super::*;
use crate::board::padstack::{UnconnectedInner, ViaUnconnectedInner, inner_lands::InnerLandResolution};

pub(super) fn edit(project: &Project, params: &Value, selected: &BTreeSet<Uuid>) -> Result<(Project, Value), CommandError> {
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
    let board = std::sync::Arc::make_mut(&mut next.board);
    for via in board.vias.iter_mut().filter(|via| selected.contains(&via.id)) {
        via.pad_stack.get_or_insert_with(Default::default).unconnected_inner =
            Some(if remove { ViaUnconnectedInner::None } else { ViaUnconnectedInner::Same });
    }
    for address in pads {
        let id = address["footprint"].as_str().unwrap_or_default();
        let number = address["pad"].as_str().unwrap_or_default();
        let properties = before.pad_properties(id, number).ok_or_else(|| invalid("Unknown plated pad"))?;
        let placed = before.placement(id).ok_or_else(|| invalid("Unknown footprint"))?;
        crate::board::transform::require_unlocked_placements(project, [Some(placed)])?;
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
        board.footprints[index].pad_overrides.insert(number.into(), pad);
        board.pad_override_format = true;
    }
    validate(project, &mut board.tracks, &mut board.vias).map_err(CommandError::InvalidParams)?;
    crate::board::padstack::validate_board(board).map_err(CommandError::InvalidParams)?;
    protect_locked(project, &next)?;
    let after = next.board_view(target).ok_or_else(|| invalid("Board unavailable"))?;
    let order = after.copper_order();
    let old = InnerLandResolution::for_inspection(before);
    let new = InnerLandResolution::for_inspection(after);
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
        for address in pads {
            let id = address["footprint"].as_str().unwrap_or_default();
            let number = address["pad"].as_str().unwrap_or_default();
            let present = |resolved: &InnerLandResolution| {
                resolved.pad_layers(id, number).is_none_or(|entries| entries.iter().any(|e| e.layer == layer && e.land.is_some()))
            };
            count(present(&old), present(&new));
        }
        layers.push(json!({"layer": layer, "removed": removed, "restored": restored}));
    }
    if via_edit_loses_contact(before, after, selected) {
        return Err(invalid("The edit would disconnect existing copper"));
    }
    for address in pads {
        let id = address["footprint"].as_str().unwrap_or_default();
        let number = address["pad"].as_str().unwrap_or_default();
        if pad_edit_loses_contact(before, after, id, number) {
            return Err(invalid("The edit would disconnect existing copper"));
        }
        if let Some(join) = short_for_pad_edit(&next, id, number).map_err(CommandError::InvalidParams)? {
            return Err(join.refuse(|a, b| format!("The edit would connect nets {a} and {b}"), &Default::default()));
        }
    }
    Ok((next, json!({"land_changes": layers, "dry_run": params["dry_run"].as_bool().unwrap_or(false)})))
}
