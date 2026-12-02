//! Quasi-static, single-ended bare surface microstrip over a homogeneous dielectric.

use std::f64::consts::{E, PI, TAU};

use super::{
    AccuracyClaim, CalculationMode, CalculationStatus, ImpedanceResult, ImpedanceSolver, ResolvedStackInputs, ResultTrust, Topology,
    UNVERIFIED_LABEL, ValidityRange,
};
use crate::schematic::MAX_CENTER_NM;

const MODEL_ID: &str = "hammerstad-jensen";
const SOURCE: &str = "E. Hammerstad and Ø. Jensen, Accurate Models for Microstrip Computer-Aided Design (1980), doi:10.1109/MWSYM.1980.1124303";
// η₀ = μ₀ c, in ohms. 2022 CODATA: https://physics.nist.gov/cgi-bin/cuu/Value?z0
const VACUUM_IMPEDANCE_OHM: f64 = 376.730_313_412;
const MIN_DK_MILLIONTHS: u32 = 1_000_000;
const MAX_DK_MILLIONTHS_EXCLUSIVE: u32 = 128_000_000;
const WIDTH_LIMIT_SCALE: i128 = 100;
const MAX_T_OVER_H_TENTHS: i128 = 3;
const RELATIVE_TARGET_TOLERANCE: f64 = 0.001;

pub(super) struct SurfaceMicrostrip;

impl ImpedanceSolver for SurfaceMicrostrip {
    fn name(&self) -> &'static str {
        MODEL_ID
    }

    fn validity_range(&self) -> ValidityRange {
        ValidityRange {
            description: "Hammerstad–Jensen (1980), bare quasi-static surface microstrip: 0.01 ≤ W/h ≤ 100 and corrected W/h ≤ 100, within the command's trace-width limit; 1 ≤ Dk < 128; implementation limit 0 ≤ t/h ≤ 0.3; no mask, dispersion, roughness or etch compensation".into(),
            checked: false,
            in_range: None,
        }
    }

    fn accuracy_claim(&self) -> Option<AccuracyClaim> {
        Some(AccuracyClaim {
            statement: "Published reference-model fit errors: <0.03% for the homogeneous impedance term and <0.2% for thin-strip effective permittivity in the stated range. These figures do not verify this implementation or bound the error of a trace estimate or fabricated board.".into(),
            source: SOURCE.into(),
            page: Some("407–408".into()),
        })
    }

    /// Return a checked estimate only for supported geometry and representable dimensions.
    fn solve(&self, inputs: &ResolvedStackInputs) -> ImpedanceResult {
        let mut result = ImpedanceResult {
            status: CalculationStatus::Unsupported,
            trust: ResultTrust::TargetOnly,
            unverified: true,
            label: UNVERIFIED_LABEL.into(),
            topology: inputs.topology,
            mode: inputs.mode,
            model: self.name().into(),
            requested_model: None,
            range: self.validity_range(),
            accuracy_stated: self.accuracy_claim(),
            z0_ohm: None,
            zdiff_ohm: None,
            width_nm: None,
            gap_nm: None,
            inputs: inputs.provenance.clone(),
            unresolved: Vec::new(),
            unsupported_reason: None,
        };
        let dimension = Microstrip::from_stack(inputs).and_then(|geometry| geometry.evaluate(inputs));
        match dimension {
            Ok((width, z0)) => {
                result.status = CalculationStatus::Ok;
                result.trust = ResultTrust::Estimated;
                result.range.in_range = Some(true);
                result.width_nm = Some(width);
                result.z0_ohm = Some(z0);
            }
            Err(refusal) => {
                let (in_range, reason) = match refusal {
                    Refusal::OutOfRange(reason) => (Some(false), reason),
                    Refusal::Quantization => (Some(true), "no integer-nanometer width meets the 0.1% target tolerance"),
                    Refusal::NotApplicable(reason) => (None, reason),
                };
                result.range.in_range = in_range;
                result.unsupported_reason = Some(reason.into());
            }
        }
        result.range.checked = result.range.in_range.is_some();
        result
    }
}

/// Quantization can prevent a result even when the checked target is inside the model range.
enum Refusal {
    OutOfRange(&'static str),
    Quantization,
    NotApplicable(&'static str),
}

struct Microstrip {
    height_nm: i64,
    t_over_h: f64,
    dk: f64,
}

impl Microstrip {
    /// Use the one explicitly resolved dielectric gap and the finished signal thickness.
    fn from_stack(inputs: &ResolvedStackInputs) -> Result<Self, Refusal> {
        let [span] = inputs.reference_spans.as_slice() else {
            return Err(Refusal::NotApplicable("surface microstrip requires one reference span"));
        };
        if inputs.topology != Topology::SurfaceMicrostrip {
            return Err(Refusal::NotApplicable("Hammerstad–Jensen is only registered for surface microstrip"));
        }
        let height_nm = span.dielectric_thickness_nm;
        let thickness = inputs.signal_copper_thickness_nm;
        if height_nm <= 0 || thickness < 0 || 10 * i128::from(thickness) > MAX_T_OVER_H_TENTHS * i128::from(height_nm) {
            return Err(Refusal::OutOfRange("surface microstrip requires positive dielectric height and 0 ≤ copper thickness / height ≤ 0.3"));
        }
        if !(MIN_DK_MILLIONTHS..MAX_DK_MILLIONTHS_EXCLUSIVE).contains(&inputs.dk_millionths) {
            return Err(Refusal::OutOfRange("surface microstrip requires 1 ≤ Dk < 128"));
        }
        Ok(Self { height_nm, t_over_h: thickness as f64 / height_nm as f64, dk: f64::from(inputs.dk_millionths) / 1e6 })
    }

    /// Intersect the physical width limits with the command's `ImpedanceLength` ceiling.
    fn width_bounds(&self) -> (i64, i64) {
        let h = i128::from(self.height_nm);
        let low = ((h + WIDTH_LIMIT_SCALE - 1) / WIDTH_LIMIT_SCALE) as i64;
        let high = (h * WIDTH_LIMIT_SCALE).min(i128::from(MAX_CENTER_NM)) as i64;
        (low, high)
    }

    /// Apply the same width bounds in both modes, then evaluate or invert the single-ended model.
    fn evaluate(&self, inputs: &ResolvedStackInputs) -> Result<(i64, f64), Refusal> {
        let (low, high) = self.width_bounds();
        let corrected_in_range = |width| self.corrected_ratio(width) <= 100.0;
        match inputs.mode {
            CalculationMode::Forward => {
                let width = inputs.width_nm.ok_or(Refusal::NotApplicable("missing trace width"))?;
                if !(low..=high).contains(&width) || !corrected_in_range(width) {
                    return Err(Refusal::OutOfRange("width / height or corrected width / height is outside the model range"));
                }
                Ok((width, self.impedance(width)))
            }
            CalculationMode::InverseWidth => {
                let target = inputs.target_z0_milliohm.ok_or(Refusal::NotApplicable("missing target impedance"))? as f64 / 1_000.0;
                if low > high || !corrected_in_range(low) {
                    return Err(Refusal::OutOfRange("width / height or corrected width / height is outside the model range"));
                }
                let high = last_true_width(low, high, corrected_in_range);
                self.solve_width(low, high, target)
            }
            CalculationMode::InverseGap => Err(Refusal::NotApplicable("surface microstrip does not solve differential gap")),
        }
    }

    /// Invert the strictly decreasing forward model on integer-nanometer widths. Inspect
    /// both sides of the crossing: rounding the continuous width need not minimize Z error.
    fn solve_width(&self, low: i64, high: i64, target: f64) -> Result<(i64, f64), Refusal> {
        if target < self.impedance(high) || target > self.impedance(low) {
            return Err(Refusal::OutOfRange("target impedance is outside the model's supported width range"));
        }
        let width = last_true_width(low, high, |width| self.impedance(width) >= target);
        let z0 = self.impedance(width);
        let (best_width, best_z0) = if width < high {
            let next = self.impedance(width + 1);
            if (next - target).abs() < (z0 - target).abs() { (width + 1, next) } else { (width, z0) }
        } else {
            (width, z0)
        };
        if (best_z0 - target).abs() <= RELATIVE_TARGET_TOLERANCE * target { Ok((best_width, best_z0)) } else { Err(Refusal::Quantization) }
    }

    /// Mixed-medium width correction from Hammerstad–Jensen, pp. 407–408.
    fn corrected_ratio(&self, width_nm: i64) -> f64 {
        let u = width_nm as f64 / self.height_nm as f64;
        if self.t_over_h == 0.0 {
            return u;
        }
        let tanh = (6.517 * u).sqrt().tanh();
        let air_increment = self.t_over_h / PI * (4.0 * E * tanh.powi(2) / self.t_over_h).ln_1p();
        u + 0.5 * air_increment * (1.0 + (self.dk - 1.0).sqrt().cosh().recip())
    }

    /// Quasi-static impedance from the paper's homogeneous impedance and effective Dk
    /// fits (pp. 407–408), both evaluated at the corrected mixed-medium width.
    fn impedance(&self, width_nm: i64) -> f64 {
        let u = self.corrected_ratio(width_nm);
        let u4 = u.powi(4);
        let a = 1.0 + ((u4 + (u / 52.0).powi(2)) / (u4 + 0.432)).ln() / 49.0 + (u / 18.1).powi(3).ln_1p() / 18.7;
        let b = 0.564 * ((self.dk - 0.9) / (self.dk + 3.0)).powf(0.053);
        let e_eff = (self.dk + 1.0) / 2.0 + (self.dk - 1.0) / 2.0 * (1.0 + 10.0 / u).powf(-a * b);
        let f = 6.0 + (TAU - 6.0) * (-(30.666 / u).powf(0.7528)).exp();
        let air_z0 = (VACUUM_IMPEDANCE_OHM / TAU) * (f / u + (2.0 / u).hypot(1.0)).ln();
        air_z0 / e_eff.sqrt()
    }
}

/// Find the last true width in a positive integer interval whose first width is true
/// and whose predicate changes at most once. The interval halves on every iteration.
fn last_true_width(mut low: i64, mut high: i64, accepts: impl Fn(i64) -> bool) -> i64 {
    while low < high {
        let mid = high - (high - low) / 2;
        if accepts(mid) {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low
}
