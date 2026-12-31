//! Apply only like-for-like minima. Preferred sizes and maxima remain design intent.
use super::{Effective, Source};
use crate::board::fabrication_profile::FabricationProfile;

impl FabricationProfile {
    pub(crate) fn minimum(&self, field: &str) -> Option<i64> {
        let constraints = &self.constraints;
        match field {
            "clearance_nm" => constraints.copper.as_ref()?.min_copper_spacing_nm,
            "min_track_width_nm" => constraints.copper.as_ref()?.min_trace_width_nm,
            "edge_clearance_nm" => constraints.copper.as_ref()?.copper_to_edge_clearance_nm,
            "min_annular_ring_nm" => constraints.holes.as_ref()?.min_annular_ring_nm,
            "min_via_diameter_nm" => constraints.holes.as_ref()?.min_via_land_diameter_nm,
            "min_via_drill_nm" | "min_plated_drill_nm" | "min_plated_slot_width_nm" => constraints.holes.as_ref()?.min_finished_plated_hole_nm,
            "min_non_plated_drill_nm" | "min_non_plated_slot_width_nm" => {
                let holes = constraints.holes.as_ref()?;
                match (holes.min_finished_unplated_hole_nm, holes.min_tool_drill_unplated_nm) {
                    (Some(finished), Some(tool)) => Some(finished.max(tool)),
                    (finished, tool) => finished.or(tool),
                }
            }
            "hole_to_hole_nm" => constraints.holes.as_ref()?.min_hole_to_hole_clearance_nm,
            _ => None,
        }
    }
}

impl Effective {
    pub(in crate::board) fn with_profile(mut self, profile: Option<&FabricationProfile>) -> Self {
        if let Some(profile) = profile {
            self.apply_profile(profile);
        }
        self
    }

    /// Reject impossible hard bounds before checking geometry, even if the caller
    /// already supplied floored values. Keep legacy unpinned diagnostics unchanged.
    pub(in crate::board) fn apply_profile_for_check(&mut self, profile: Option<&FabricationProfile>) -> Result<(), String> {
        let Some(profile) = profile else { return Ok(()) };
        self.apply_profile(profile);
        self.values.validate_limits().map_err(|error| format!("Pinned fabrication profile conflicts with board limits: {error}"))
    }

    fn apply_profile(&mut self, profile: &FabricationProfile) {
        let mut attribute = |field: &str| {
            let requested = matches!(self.sources.get(field), Some(Source::Request));
            self.sources
                .insert(field.into(), Source::FabricationProfile { profile: profile.id, revision: profile.revision, entry: None, requested });
        };
        let values = &mut self.values;
        for (field, value) in [
            ("clearance_nm", &mut values.clearance_nm),
            ("min_track_width_nm", &mut values.min_track_width_nm),
            ("edge_clearance_nm", &mut values.edge_clearance_nm),
            ("min_annular_ring_nm", &mut values.min_annular_ring_nm),
            ("min_via_diameter_nm", &mut values.min_via_diameter_nm),
            ("min_via_drill_nm", &mut values.min_via_drill_nm),
            ("min_plated_drill_nm", &mut values.min_plated_drill_nm),
            ("min_plated_slot_width_nm", &mut values.min_plated_slot_width_nm),
            ("min_non_plated_drill_nm", &mut values.min_non_plated_drill_nm),
            ("min_non_plated_slot_width_nm", &mut values.min_non_plated_slot_width_nm),
        ] {
            if let Some(minimum) = profile.minimum(field).filter(|minimum| *minimum > *value) {
                *value = minimum;
                attribute(field);
            }
        }
        if let Some(minimum) = profile.minimum("hole_to_hole_nm").filter(|minimum| self.hole_spacing.hole_to_hole_nm.is_none_or(|v| v < *minimum)) {
            self.hole_spacing.hole_to_hole_nm = Some(minimum);
            attribute("hole_to_hole_nm");
        }
    }
}
