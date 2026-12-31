//! Compare against an existing process without adopting it or modifying design rules.
use super::{BoardSetup, FabricationProfile, Kind, Review, ViaType};
use crate::board::fabrication_profile::ViaLayerSpan;

/// Name the limits that the profile does not state.
fn list_omitted(limits: &[(&str, bool)]) -> String {
    limits.iter().filter(|(_, stated)| !stated).map(|(name, _)| *name).collect::<Vec<_>>().join(", ")
}

impl Review {
    pub(super) fn check(&mut self, t: &ViaType, p: &FabricationProfile, setup: &BoardSetup, start: usize, end: usize) {
        self.check_construction(&t.name, t.kind, start, end, t.diameter_nm, t.drill_nm, &t.requirements, p, setup);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn check_construction(
        &mut self,
        subject: &str,
        kind: Kind,
        start: usize,
        end: usize,
        diameter_nm: i64,
        drill_nm: i64,
        requirements: &str,
        p: &FabricationProfile,
        setup: &BoardSetup,
    ) {
        let label = format!("{} ({} revision {}), {subject}", p.name, p.id, p.revision);
        if !requirements.is_empty() {
            self.unverified.push(format!("{label}: confirm {requirements}"));
        }
        let mut minimum = |field: &str, actual: i64, limit: Option<i64>| {
            if let Some(min) = limit
                && actual < min
            {
                self.conflicts.push(format!("{label}: {field} {actual} nm below {min} nm minimum"));
            }
        };
        let ring = (diameter_nm - drill_nm) / 2;
        let holes = p.constraints.holes.as_ref();
        let omitted = list_omitted(&[
            ("holes.min_finished_plated_hole_nm", holes.is_some_and(|h| h.min_finished_plated_hole_nm.is_some())),
            ("holes.min_tool_drill_plated_nm", holes.is_some_and(|h| h.min_tool_drill_plated_nm.is_some())),
            ("holes.min_via_land_diameter_nm", holes.is_some_and(|h| h.min_via_land_diameter_nm.is_some())),
            ("holes.min_annular_ring_nm", holes.is_some_and(|h| h.min_annular_ring_nm.is_some())),
        ]);
        if !omitted.is_empty() {
            self.not_checked.push(format!("{label}: profile omits {omitted}"));
        }
        if let Some(h) = holes {
            minimum("finished plated hole", drill_nm, h.min_finished_plated_hole_nm);
            minimum("via land", diameter_nm, h.min_via_land_diameter_nm);
            minimum("annular ring", ring, h.min_annular_ring_nm);
            if let Some(tool) = h.min_tool_drill_plated_nm
                && drill_nm < tool
            {
                self.unverified.push(format!("{label}: tool drill minimum {tool} nm; only finished hole specified"));
            }
        }
        let caps = p.constraints.via_capabilities.as_ref();
        let through = kind == Kind::Through;
        let span = ViaLayerSpan { start_copper_index: (start + 1) as u16, end_copper_index: (end + 1) as u16 };
        if !through && caps.is_some_and(|c| c.offers_for_microvias_only(span)) {
            self.unverified.push(format!("{label}: span {}:{} offered for microvias only; via limits not compared", start + 1, end + 1));
            return;
        }
        let limits = if through {
            caps.and_then(|c| c.through.as_ref()).map(|c| {
                (c.supported, c.min_finished_hole_nm, c.min_land_diameter_nm, c.min_annular_ring_nm, c.min_drill_nm, c.max_aspect_ratio.as_deref())
            })
        } else {
            caps.and_then(|c| c.blind_buried.as_ref()).map(|c| {
                (c.supported, c.min_finished_hole_nm, c.min_land_diameter_nm, c.min_annular_ring_nm, c.min_drill_nm, c.max_aspect_ratio.as_deref())
            })
        };
        let Some((supported, hole, land, annular, tool, ratio)) = limits else {
            self.unverified.push(format!("{label}: {kind:?} via capability unspecified"));
            return;
        };
        if !supported {
            self.conflicts.push(format!("{label}: {kind:?} vias not supported"));
            return;
        }
        let omitted = list_omitted(&[
            ("min_finished_hole_nm", hole.is_some()),
            ("min_land_diameter_nm", land.is_some()),
            ("min_annular_ring_nm", annular.is_some()),
            ("min_drill_nm", tool.is_some()),
            ("max_aspect_ratio", ratio.is_some()),
        ]);
        if !omitted.is_empty() {
            let entry = if through { "through" } else { "blind_buried" };
            self.not_checked.push(format!("{label}: profile's {entry} via capability omits {omitted}"));
        }
        minimum("finished via hole", drill_nm, hole);
        minimum("via land", diameter_nm, land);
        minimum("via annular ring", ring, annular);
        if let Some(min) = tool
            && drill_nm < min
        {
            self.unverified.push(format!("{label}: via tool drill minimum {min} nm; only finished hole specified"));
        }
        if !through
            && let Some(c) = caps.and_then(|c| c.blind_buried.as_ref())
            && !c.permitted_spans.contains(&span)
        {
            self.conflicts.push(format!("{label}: span {}:{} not in permitted_spans", start + 1, end + 1));
        }
        if let Some(raw_ratio) = ratio {
            if !through {
                self.unverified.push(format!("{label}: blind/buried drill depth unknown for {raw_ratio}:1 aspect ratio limit"));
            } else if let Ok(max) = raw_ratio.parse::<f64>() {
                match setup.stackup().finished_thickness_nm {
                    // The tool is at least as large as the finished hole, so the finished hole can
                    // prove this limit but cannot demonstrate a violation.
                    Some(depth) if depth as f64 / drill_nm as f64 > max * (1. + 1e-12) => {
                        self.unverified.push(format!("{label}: finished hole exceeds the {max}:1 maximum aspect ratio; drill size unspecified"))
                    }
                    None => self.unverified.push(format!("{label}: missing board thickness for aspect ratio")),
                    _ => {}
                }
            } else {
                self.unverified.push(format!("{label}: aspect ratio limit {raw_ratio} could not be evaluated"));
            }
        }
    }
}
