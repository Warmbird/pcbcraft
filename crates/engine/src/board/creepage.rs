//! Dimensional inputs for creepage measurement. This module does not measure paths or assess compliance.

/// Pollution degrees with a tabulated minimum groove width in IEC 60664-1:2007 §6.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollutionDegree {
    /// Pollution degree 1.
    One,
    /// Pollution degree 2.
    Two,
    /// Pollution degree 3.
    Three,
}

/// Return the smallest whole-nanometre width that meets dimension X in IEC 60664-1:2007 §6.2.
/// `required_clearance_nm` is the applicable clearance requirement, not a measured air gap.
/// Below 3 mm, use one third of that requirement if it reduces the tabulated minimum.
/// Round the result up so a groove even slightly narrower than X does not qualify.
/// Return `None` for a nonpositive requirement rather than treating it as a zero-width threshold.
pub fn minimum_groove_width_nm(degree: PollutionDegree, required_clearance_nm: i64) -> Option<i64> {
    let table_nm = match degree {
        PollutionDegree::One => 250_000,
        PollutionDegree::Two => 1_000_000,
        PollutionDegree::Three => 1_500_000,
    };
    match required_clearance_nm {
        ..=0 => None,
        1..3_000_000 => Some(table_nm.min((required_clearance_nm + 2) / 3)),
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
    }

    #[test]
    fn reduces_only_when_one_third_is_smaller() {
        assert_eq!(minimum_groove_width_nm(One, 1_500_000), Some(250_000));
        assert_eq!(minimum_groove_width_nm(One, 600_000), Some(200_000));
        assert_eq!(minimum_groove_width_nm(Two, 1_500_000), Some(500_000));
        assert_eq!(minimum_groove_width_nm(Three, 1_500_001), Some(500_001));
    }

    #[test]
    fn rejects_nonpositive_clearance_without_rounding_positive_x_to_zero() {
        assert_eq!(minimum_groove_width_nm(Two, -1), None);
        assert_eq!(minimum_groove_width_nm(Two, 0), None);
        assert_eq!(minimum_groove_width_nm(Two, 1), Some(1));
    }
}
