//! Board-local intent is tied to a placement, pad and addressed profile segment.
//! Moving the outline never discovers a replacement edge implicitly.
use super::{BoardView, Contour, Outline, Point, Session, Uuid, in_contour};
use crate::{CommandError, board::view::PadView};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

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
}

impl Session {
    /// Capture the unique current edge of every marked pad as one revision-checked edit.
    pub(crate) fn bind_castellations(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params["board"].as_str())?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let outline = view.outline_edges();
        let stock = outline.closed_material().ok().map(|(stock, _)| crate::board::view::AnalyticLand::new(stock));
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
                if stock.as_ref().is_none_or(|stock| super::super::track::clip_contact(pad, stock, edge).is_none()) {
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
