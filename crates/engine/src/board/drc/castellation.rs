//! Board-local intent is tied to a placement, pad and addressed profile segment.
//! Moving the outline never discovers a replacement edge implicitly.
use super::{BoardView, Contour, Outline, Point, Session, Uuid, in_contour};
use crate::{
    CommandError, Project,
    board::{
        class_rules::NetRules,
        view::{AnalyticLand, ContactPiece, PadView},
    },
};
use pcbcraft_geometry::planar::{Operation, Regions};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const BIND_CASTELLATIONS: &str = "pcb.bind_castellations";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    drawing: Uuid,
    segment: usize,
}

impl Binding {
    pub(in crate::board) const fn new(drawing: Uuid, segment: usize) -> Self {
        Self { drawing, segment }
    }

    pub(in crate::board) const fn drawing(self) -> Uuid {
        self.drawing
    }

    pub(in crate::board) const fn segment(self) -> usize {
        self.segment
    }
}

pub(crate) type Bindings = BTreeMap<String, Binding>;

impl Outline {
    /// A tangent, endpoint, arc, nested contour or second intersection is not a half-hole.
    /// Require intersection at both design and written tool diameters.
    fn candidate(&self, pad: &PadView) -> Option<(Binding, usize)> {
        if !pad.through_hole
            || pad.plated_slot.is_some()
            || pad.finished_hole.is_some_and(|hole| hole.press_fit)
            || !self.ambiguous.is_empty()
            || self.cutout_error.is_some()
        {
            return None;
        }
        let diameter = pad.drill_nm?;
        let written = crate::board::fabrication::written_drill_nm(diameter);
        let circle = |d: i64| Contour::capsule(pad.center, pad.center, d as f64 / 2.);
        let hole = circle(diameter.max(written));
        let mut touching = self.edges.iter().enumerate().filter(|(_, edge)| edge.measure(&hole).0 <= 0.);
        let (index, edge) = touching.next()?;
        if touching.next().is_some() || !edge.closed || edge.arc.is_some() || !edge.measure(&circle(diameter.min(written))).1 {
            return None;
        }
        let outside = |p: Point| {
            let dx = i128::from(p.x_nm) - i128::from(pad.center.x_nm);
            let dy = i128::from(p.y_nm) - i128::from(pad.center.y_nm);
            4 * (dx * dx + dy * dy) > i128::from(diameter.max(written)).pow(2)
        };
        if !outside(edge.start)
            || !outside(edge.end)
            || self.polygons.iter().zip(&self.drawings).any(|(polygon, id)| *id != edge.drawing && in_contour(edge.start, polygon))
        {
            return None;
        }
        let segment = self.edges[..index].iter().rev().take_while(|other| other.drawing == edge.drawing).count();
        Some((Binding { drawing: edge.drawing, segment }, index))
    }

    /// Revalidate both the drawing identity and the addressed segment against the live hole.
    pub(in crate::board) fn bound_edge(&self, bindings: &Bindings, key: &str, pad: &PadView) -> Option<usize> {
        let saved = bindings.get(key)?;
        let (actual, index) = self.candidate(pad)?;
        (*saved == actual).then_some(index)
    }
}

impl Project {
    /// Drop the castellation bindings this edit of `previous` left without a subject, in the same
    /// undo step. Every edit is prepared through here, so no command prunes on its own. A binding
    /// stays while its placement still has that pad marked castellated and its outline drawing can
    /// still exist. Moving either one keeps it: the checks then report the pad until it is bound
    /// again or moved back.
    pub(crate) fn prune_castellations(&mut self, previous: &Self) {
        if self.board.castellations.is_empty() || Arc::ptr_eq(&previous.board, &self.board) {
            return;
        }
        let Some(target) = self.board_target() else { return };
        let mut pads = BTreeSet::new();
        // Footprint-owned open paths form joined contours, whose IDs no authored drawing has.
        // Footprint cutouts join the authored paths only when one of those is open.
        let (mut segments, mut cutouts) = (false, false);
        for footprint in self.board.footprints() {
            let Some(definition) = self.board.definition_for(footprint) else { continue };
            segments |= !definition.outline_segments.is_empty();
            cutouts |= !definition.outline_cutouts.is_empty();
            pads.extend(definition.pads.iter().filter(|pad| pad.castellated).map(|pad| format!("footprint-{}:{}", footprint.id, pad.number)));
        }
        let ids = |project: &Self| -> BTreeSet<Uuid> {
            let Some(view) = project.board_view(target) else { return BTreeSet::new() };
            match &project.board.drawings {
                Some(data) => data.items.iter().map(|drawing| drawing.id).collect(),
                None => view.legacy_outline_drawing().into_iter().map(|drawing| drawing.id).collect(),
            }
        };
        let (before, after) = (ids(previous), ids(self));
        let joined = segments || cutouts && self.board_view(target).is_some_and(|view| view.authored_outline().iter().any(|drawing| !drawing.closed));
        let keep = |key: &String, binding: &Binding| {
            pads.contains(key) && (after.contains(&binding.drawing) || joined && !before.contains(&binding.drawing))
        };
        if self.board.castellations.iter().all(|(key, binding)| keep(key, binding)) {
            return;
        }
        Arc::make_mut(&mut self.board).castellations.retain(|key, binding| keep(key, binding));
    }
}

impl BoardView<'_> {
    /// Skip contact preflight when no definition can supply a castellated pad.
    pub(in crate::board) fn has_castellations(self) -> bool {
        self.project().board.definitions.values().any(|definition| definition.has_castellated_pads())
    }

    /// Require a resolved edge and finished material for each placement before plotting.
    pub(in crate::board) fn check_castellations(self) -> Result<bool, String> {
        if !self.has_castellations() {
            return Ok(false);
        }
        let mut any = false;
        for placement in self.footprints() {
            for pad in placement.pads.iter().filter(|pad| pad.castellated) {
                if pad.contact.is_none() {
                    return Err(format!(
                        "Unresolved castellated pad {}:{}: bind a circular plated hole to one straight exterior edge.",
                        placement.id, pad.number
                    ));
                }
                if pad.finished_hole.is_some_and(|hole| hole.press_fit) {
                    return Err(format!("Castellated pad {}:{} cannot be a press-fit hole.", placement.id, pad.number));
                }
                any = true;
            }
        }
        Ok(any)
    }

    /// Where a track of `width_nm` on `layer` can end on this pad of placement `owner`. A bound
    /// castellation is cut by the board edge, so its contact must leave the pad net's edge
    /// clearance beside the track; other pads give [`PadView::contact_on`]. `None` when the pad has
    /// no contact on the layer.
    ///
    /// # Errors
    /// Refuses a bound castellation whose retained copper has no such point, and unusable rules.
    pub fn route_contact(self, owner: &str, pad: &PadView, layer: Uuid, width_nm: i64) -> Result<Option<Point>, CommandError> {
        let nominal = pad.contact_on(layer);
        let Some(mut pieces) = pad.barrel_pieces_on(layer) else { return Ok(nominal) };
        let baseline = self.effective_rules();
        let values = baseline.values;
        let applied = match (NetRules::new(self, baseline)?, pad.net_membership) {
            (Some(rules), Some(member)) => rules.resolve(self.project(), &[member])?,
            _ => None,
        };
        let clearance_nm = applied.map_or(values, |policy| policy.hard_values(values)).edge_clearance_nm;
        let outline = self.outline_edges();
        let half_nm = width_nm as f64 / 2.;
        let fits = |at: &Point| pad.outside_bore(*at) && outline.allows_copper(&Contour::capsule(*at, *at, half_nm), clearance_nm);
        if nominal.as_ref().is_some_and(fits) {
            return Ok(nominal);
        }
        let reach_nm = half_nm + clearance_nm as f64;
        let bound = pad.contact.as_ref().and_then(|contact| outline.edges.get(contact.edge));
        let open = |piece: &ContactPiece| {
            // Equality is legal. A boolean difference loses a tangent point or a sliver
            // narrower than its rounding tolerance, so test the normal on the grid first.
            let covered = |at: &Point| piece.material.contains_point(pad.center, *at) && fits(at);
            if let Some(edge) = bound
                && let Some(points) = piece.material.set_back_points(pad, [edge.start, edge.end], Some(reach_nm))
                && let Some(point) = points.into_iter().find(covered)
            {
                return Some(point);
            }
            // Irregular lands can have room off that normal. Check the rounded result against
            // the actual piece and all edges, including open arcs, rather than padding the cut.
            let copper = piece.material.contour(pad.center);
            let mut rest = (*piece.material.regions).clone();
            for edge in outline.edges.iter().filter(|edge| edge.arc.is_none() && edge.measure(&copper).0 <= reach_nm) {
                let near = Regions::rounded_core(&[[edge.start.x_nm, edge.start.y_nm], [edge.end.x_nm, edge.end.y_nm]], reach_nm).ok()?;
                rest = rest.boolean(&near, Operation::Difference).ok()?;
            }
            pad.annular_contact(&rest).filter(covered)
        };
        pieces.find_map(open).map(Some).ok_or_else(|| {
            CommandError::InvalidParams(format!(
                "castellated pad {owner}:{} has no copper inside the board where a {width_nm} nm track can end with the {clearance_nm} nm edge clearance; use a narrower track or a smaller edge clearance",
                pad.number
            ))
        })
    }
}

impl Session {
    /// Capture the unique current edge of every marked pad as one revision-checked edit.
    pub(crate) fn bind_castellations(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params["board"].as_str())?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let outline = view.outline_edges();
        let stock = outline.closed_material().ok().map(|(stock, _)| AnalyticLand::new(stock));
        let mut bindings = Bindings::new();
        for placement in view.footprints() {
            for pad in placement.pads.iter().filter(|pad| pad.castellated) {
                let key = format!("{}:{}", placement.id, pad.number);
                if pad.finished_hole.is_some_and(|hole| hole.press_fit) {
                    return Err(CommandError::InvalidParams(format!("Unresolved castellated pad {key}: press-fit holes cannot be castellated.")));
                }
                let (binding, edge) = outline
                    .candidate(pad)
                    .ok_or_else(|| CommandError::InvalidParams(format!("Unresolved castellated pad {key}: expected one straight exterior edge.")))?;
                if stock.as_ref().is_none_or(|stock| super::super::track::clip_contact(pad, stock, &outline, edge).is_none()) {
                    return Err(CommandError::InvalidParams(format!(
                        "Unresolved castellated pad {key}: no barrel-connected copper remains inside the board outline."
                    )));
                }
                bindings.insert(key, binding);
            }
        }
        if bindings == project.board.castellations {
            return Ok(());
        }
        let mut next = project.clone();
        Arc::make_mut(&mut next.board).castellations = bindings;
        self.change(next)
    }
}
