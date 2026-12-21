//! Manual preview input for the layout editor. No obstacle search or claim of routability.
use super::{CommandError, Point, RoutingJobOutcome, RoutingProposal, RoutingRun, Session, Track, Via};
use crate::board::{
    setup::{LayerPurpose, Side},
    track::{DEFAULT_VIA_DIAMETER_NM, DEFAULT_VIA_DRILL_NM, DEFAULT_WIDTH_NM},
    view::BoardTarget,
};

impl Session {
    /// Sketch a user-selected range of airwires, alternating the side of the offset for
    /// adjacent connections. Top-layer ends, optionally bridged on the bottom through two vias.
    /// The result is only a proposal: even a geometrically impossible sketch can be inspected.
    pub fn sketch_airwires(
        &self,
        target: BoardTarget,
        first: usize,
        count: usize,
        offset_nm: i64,
        bridge: bool,
    ) -> Result<(RoutingProposal, RoutingRun), CommandError> {
        if !(1..=16).contains(&count) || offset_nm.unsigned_abs() > 100_000_000 || bridge && offset_nm == 0 {
            return Err(CommandError::InvalidParams("Choose 1–16 connections and an offset within 100 mm (nonzero for a bridge).".into()));
        }
        let started = web_time::Instant::now();
        let query = self.clearance_query_with_rules(target, &serde_json::json!({}))?;
        let board = self.project().and_then(|p| p.board_view(target)).ok_or_else(|| CommandError::Unavailable("Missing board.".into()))?;
        let wires = board.ratsnest().map_err(CommandError::Unavailable)?;
        let lines = wires
            .lines
            .get(first..first.saturating_add(count))
            .ok_or_else(|| CommandError::InvalidParams(format!("Choose a range within the {} available airwires.", wires.lines.len())))?;
        let layers = board.layers();
        let layer = |side| {
            layers
                .iter()
                .find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(side))
                .map(|l| l.id)
                .ok_or_else(|| CommandError::Unavailable("Set up the board copper layers first.".into()))
        };
        let top = layer(Side::Front)?;
        let middle = if bridge { layer(Side::Back)? } else { top };
        let mut proposal = RoutingProposal::new(&query);
        for (index, line) in lines.iter().enumerate() {
            let (a, b) = (line.from.position, line.to.position);
            let source = |at| {
                RoutingProposal::source_index_at(&query, top, at).filter(|&i| query.objects()[i].intended_nets.as_slice() == [line.net]).ok_or_else(
                    || {
                        CommandError::InvalidParams(format!(
                            "Airwire {} needs two unambiguous top copper contacts on the same net.",
                            first + index + 1
                        ))
                    },
                )
            };
            let from = Some(source(a)?);
            source(b)?;
            let label = Some(format!("Net {} · {}", line.net + 1, board.net_membership_name(line.net).as_deref().unwrap_or("Unnamed")));
            let offset = if index % 2 == 0 { offset_nm } else { -offset_nm };
            let shift = |mut p: Point| {
                if a.x_nm.abs_diff(b.x_nm) >= a.y_nm.abs_diff(b.y_nm) {
                    p.y_nm += offset;
                } else {
                    p.x_nm += offset;
                }
                p
            };
            let (c, d) = (shift(a), shift(b));
            for (start, end, layer) in [(a, c, top), (c, d, middle), (d, b, top)] {
                if start != end {
                    proposal.add_track(
                        Track { id: crate::fresh_id()?, locked: false, layer, start, end, width_nm: DEFAULT_WIDTH_NM },
                        from,
                        label.clone(),
                    )?;
                }
            }
            if bridge {
                for at in [c, d] {
                    proposal.add_via(
                        Via {
                            id: crate::fresh_id()?,
                            locked: false,
                            net_assignment: None,
                            stitch_group: None,
                            protection: None,
                            span: None,
                            at,
                            diameter_nm: DEFAULT_VIA_DIAMETER_NM,
                            drill_nm: DEFAULT_VIA_DRILL_NM,
                            test_points: Default::default(),
                        },
                        from,
                        label.clone(),
                    )?;
                }
            }
        }
        let run = RoutingRun {
            outcome: RoutingJobOutcome::Finished,
            runtime_ms: started.elapsed().as_millis() as u64,
            peak_memory_bytes: None,
            workload: None,
            reference: None,
        };
        Ok((proposal, run))
    }
}
