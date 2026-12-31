//! Compare against an existing process without adopting it or modifying design rules.
use super::{BoardSetup, FabricationProfile, Kind, Review, ViaType};
use crate::board::fabrication_profile::ViaLayerSpan;

impl Review {
    pub(super) fn check(&mut self, t: &ViaType, p: &FabricationProfile, setup: &BoardSetup, start: usize, end: usize) {
        let label = format!("{} ({} revision {}), {}", p.name, p.id, p.revision, t.name);
        if !t.requirements.is_empty() {
            self.unverified.push(format!("{label}: confirm {}", t.requirements));
        }
        let mut minimum = |field: &str, actual: i64, limit: Option<i64>| {
            if let Some(min) = limit
                && actual < min
            {
                self.conflicts.push(format!("{label}: {field} {actual} nm below {min} nm minimum"));
            }
        };
        let ring = (t.diameter_nm - t.drill_nm) / 2;
        if let Some(h) = &p.constraints.holes {
            minimum("finished plated hole", t.drill_nm, h.min_finished_plated_hole_nm);
            minimum("via land", t.diameter_nm, h.min_via_land_diameter_nm);
            minimum("annular ring", ring, h.min_annular_ring_nm);
            if let Some(tool) = h.min_tool_drill_plated_nm
                && t.drill_nm < tool
            {
                self.unverified.push(format!("{label}: tool drill minimum {tool} nm; only finished hole specified"));
            }
        }
        let caps = p.constraints.via_capabilities.as_ref();
        let through = t.kind == Kind::Through;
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
            self.unverified.push(format!("{label}: {:?} via capability unspecified", t.kind));
            return;
        };
        let span = ViaLayerSpan { start_copper_index: (start + 1) as u16, end_copper_index: (end + 1) as u16 };
        let blind = (!through).then(|| caps.and_then(|c| c.blind_buried.as_ref())).flatten();
        if let Some(blind) = blind {
            let micro = caps.and_then(|c| c.microvia.as_ref()).is_some_and(|c| c.supported && c.permitted_spans.contains(&span));
            if !(blind.supported && blind.permitted_spans.contains(&span)) && micro {
                self.unverified.push(format!("{label}: span {}:{} offered for microvias only; drilling method unspecified", start + 1, end + 1));
                return;
            }
        }
        if !supported {
            self.conflicts.push(format!("{label}: {:?} vias not supported", t.kind));
            return;
        }
        let mut omitted = Vec::new();
        if hole.is_none() {
            omitted.push("min_finished_hole_nm");
        }
        if land.is_none() {
            omitted.push("min_land_diameter_nm");
        }
        if annular.is_none() {
            omitted.push("min_annular_ring_nm");
        }
        if tool.is_none() {
            omitted.push("min_drill_nm");
        }
        if ratio.is_none() {
            omitted.push("max_aspect_ratio");
        }
        if !omitted.is_empty() {
            self.not_checked.push(format!("{label}: profile omits {}", omitted.join(", ")));
        }
        minimum("finished via hole", t.drill_nm, hole);
        minimum("via land", t.diameter_nm, land);
        minimum("via annular ring", ring, annular);
        if let Some(min) = tool
            && t.drill_nm < min
        {
            self.unverified.push(format!("{label}: via tool drill minimum {min} nm; only finished hole specified"));
        }
        if let Some(blind) = blind
            && !blind.permitted_spans.contains(&span)
        {
            self.conflicts.push(format!("{label}: span {}:{} not in permitted_spans", start + 1, end + 1));
        }
        if let Some(raw_ratio) = ratio {
            if !through {
                self.unverified.push(format!("{label}: blind/buried drill depth unknown for {raw_ratio}:1 aspect ratio limit"));
            } else if let Ok(max) = raw_ratio.parse::<f64>() {
                match setup.stackup().finished_thickness_nm {
                    Some(depth) if depth as f64 / t.drill_nm as f64 > max * (1. + 1e-12) => {
                        self.conflicts.push(format!("{label}: aspect ratio exceeds {max}:1 maximum"))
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
