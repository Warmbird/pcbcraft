//! Dimensional inputs for creepage measurement. This module does not measure paths or assess compliance.

pub use super::spacing_tables::PollutionDegree;

/// Return the smallest whole-nanometre width that meets dimension X in IEC 60664-1:2007 §6.2.
/// `required_clearance_nm` is the applicable clearance requirement, not a measured air gap.
/// Below 3 mm, use one third of that requirement if it reduces the tabulated minimum.
/// Round the result up so a groove even slightly narrower than X does not qualify.
/// Return `None` for pollution degree 4 (not tabulated) or a nonpositive requirement rather
/// than substituting a default or zero-width threshold.
pub fn minimum_groove_width_nm(degree: PollutionDegree, required_clearance_nm: i64) -> Option<i64> {
    let table_nm = match degree {
        PollutionDegree::One => 250_000,
        PollutionDegree::Two => 1_000_000,
        PollutionDegree::Three => 1_500_000,
        PollutionDegree::Four => return None,
    };
    match required_clearance_nm {
        ..=0 => None,
        1..3_000_000 => Some(table_nm.min(required_clearance_nm.div_ceil(3))),
        _ => Some(table_nm),
    }
}

#[cfg(test)]
mod tests {
    use super::{PollutionDegree::*, minimum_groove_width_nm};

    #[test]
    fn uses_table_at_and_above_three_millimetres() {
        // IEC 60664-1:2007 §6.2, dimension X table. The reduction is strictly below 3 mm.
        for (degree, expected) in [(One, 250_000), (Two, 1_000_000), (Three, 1_500_000)] {
            assert_eq!(minimum_groove_width_nm(degree, 3_000_000), Some(expected));
            assert_eq!(minimum_groove_width_nm(degree, i64::MAX), Some(expected));
        }
        assert_eq!(minimum_groove_width_nm(Three, 2_999_999), Some(1_000_000));
        assert_eq!(minimum_groove_width_nm(Two, 2_999_999), Some(1_000_000));
        assert_eq!(minimum_groove_width_nm(Two, 2_999_997), Some(999_999));
    }

    #[test]
    fn reduces_only_when_one_third_is_smaller() {
        assert_eq!(minimum_groove_width_nm(One, 1_500_000), Some(250_000));
        assert_eq!(minimum_groove_width_nm(One, 750_000), Some(250_000));
        assert_eq!(minimum_groove_width_nm(One, 749_997), Some(249_999));
        assert_eq!(minimum_groove_width_nm(One, 600_000), Some(200_000));
        assert_eq!(minimum_groove_width_nm(Two, 1_500_000), Some(500_000));
        assert_eq!(minimum_groove_width_nm(Three, 1_500_001), Some(500_001));
    }

    #[test]
    fn rejects_nonpositive_clearance_without_rounding_positive_x_to_zero() {
        assert_eq!(minimum_groove_width_nm(Two, i64::MIN), None);
        assert_eq!(minimum_groove_width_nm(Two, -1), None);
        assert_eq!(minimum_groove_width_nm(Two, 0), None);
        assert_eq!(minimum_groove_width_nm(Two, 1), Some(1));
        assert_eq!(minimum_groove_width_nm(Two, 3), Some(1));
        assert_eq!(minimum_groove_width_nm(Two, 4), Some(2));
    }

    #[test]
    fn rejects_pollution_degree_four() {
        for clearance in [i64::MIN, -1, 0, 1, 1_500_000, 3_000_000, i64::MAX] {
            assert_eq!(minimum_groove_width_nm(Four, clearance), None);
        }
    }

    #[test]
    fn accepts_declared_pollution_degree_via_into() {
        assert_eq!(minimum_groove_width_nm(crate::creepage::PollutionDegree::Two.into(), 3_000_000), Some(1_000_000));
        assert_eq!(minimum_groove_width_nm(crate::creepage::PollutionDegree::Two.into(), 1_500_000), Some(500_000));
        assert_eq!(minimum_groove_width_nm(crate::creepage::PollutionDegree::Three.into(), 3_000_000), Some(1_500_000));
        assert_eq!(minimum_groove_width_nm(crate::creepage::PollutionDegree::Four.into(), 3_000_000), None);
    }
}
