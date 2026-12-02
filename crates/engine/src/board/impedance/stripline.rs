//! Single-ended TEM stripline between adjacent reference planes in one uniform dielectric.

use std::f64::consts::PI;

use super::{
    AccuracyClaim, CalculationMode, CalculationStatus, ImpedanceResult, ImpedanceSolver, ResolvedStackInputs, ResultTrust, Topology,
    UNVERIFIED_LABEL, ValidityRange,
};
use crate::schematic::MAX_CENTER_NM;

const COHN: &str = "S. B. Cohn, Characteristic Impedance of the Shielded-Strip Transmission Line (1954), doi:10.1109/TMTT.1954.1124875";
const OFFSET: &str = "AAVICO, Stripline impedance calculator, Off-centre strip (two half-capacitances); centred terms: S. B. Cohn (1954), doi:10.1109/TMTT.1954.1124875";
// Intrinsic impedance of vacuum in ohms (2022 CODATA): https://physics.nist.gov/cgi-bin/cuu/Value?z0
const VACUUM_IMPEDANCE_OHM: f64 = 376.730_313_412;
const TARGET_TOLERANCE: f64 = 0.001;

pub(super) enum Stripline {
    Symmetric,
    Asymmetric,
}

impl ImpedanceSolver for Stripline {
    /// Identify the selected model even when stack resolution prevents evaluation.
    fn name(&self) -> &'static str {
        match self {
            Self::Symmetric => "cohn-stripline",
            Self::Asymmetric => "cohn-stripline-half-capacitance",
        }
    }

    /// Report the implementation envelope, not a qualification of the physical stack.
    fn validity_range(&self) -> ValidityRange {
        ValidityRange {
            description: "Uniform isotropic dielectric and ideal parallel reference planes; 1 ≤ Dk ≤ 128; positive adjacent dielectric heights; far/near height ≤ 2 (equal for symmetric). For each reflected spacing B = 2h + t: 0.05 ≤ W/B ≤ 2 at t = 0; 0.35 ≤ W/B ≤ 2 and t/B ≤ 0.25 at t > 0, within the command's trace-width limit. No loss, roughness, etch or plane-edge correction.".into(),
            checked: false,
            in_range: None,
        }
    }

    /// Do not transfer Cohn's centred accuracy statement to the offset approximation.
    fn accuracy_claim(&self) -> Option<AccuracyClaim> {
        let (source, page, statement) = match self {
            Self::Symmetric => (
                COHN,
                "52–57",
                "Exact for the ideal centred zero-thickness TEM geometry. Cohn reports 1.2% agreement of his approximation with the exact thin solution and expects comparable accuracy up to t/B = 0.25; this is not a fabrication tolerance.",
            ),
            Self::Asymmetric => (
                OFFSET,
                "Off-centre strip",
                "The reference describes the half-capacitance approximation as good to a few percent for moderate offsets. That is not a verified accuracy figure for this implementation; the centred accuracy statement does not bound offset error.",
            ),
        };
        Some(AccuracyClaim { source: source.into(), page: Some(page.into()), statement: statement.into() })
    }

    /// Return a numeric estimate only for a valid geometry and a representable width.
    fn solve(&self, inputs: &ResolvedStackInputs) -> ImpedanceResult {
        let outcome = Geometry::from_stack(self, inputs).and_then(|geometry| geometry.evaluate(inputs));
        let (status, trust, width_nm, z0_ohm, in_range, unsupported_reason) = match outcome {
            Ok((width, impedance)) => (CalculationStatus::Ok, ResultTrust::Estimated, Some(width), Some(impedance), Some(true), None),
            Err(refusal) => {
                let (in_range, reason) = match refusal {
                    Refusal::OutOfRange(reason) => (Some(false), reason),
                    Refusal::Quantization => (Some(true), "no integer-nanometer width meets the 0.1% target tolerance"),
                    Refusal::NotApplicable(reason) => (None, reason),
                };
                (CalculationStatus::Unsupported, ResultTrust::TargetOnly, None, None, in_range, Some(reason.into()))
            }
        };
        ImpedanceResult {
            status,
            trust,
            unverified: true,
            label: UNVERIFIED_LABEL.into(),
            topology: inputs.topology,
            mode: inputs.mode,
            model: self.name().into(),
            requested_model: None,
            range: ValidityRange { checked: in_range.is_some(), in_range, ..self.validity_range() },
            accuracy_stated: self.accuracy_claim(),
            z0_ohm,
            zdiff_ohm: None,
            width_nm,
            gap_nm: None,
            inputs: inputs.provenance.clone(),
            unresolved: Vec::new(),
            unsupported_reason,
        }
    }
}

/// Distinguish applicability mismatches, out-of-range inputs, and integer quantization misses.
enum Refusal {
    OutOfRange(&'static str),
    Quantization,
    NotApplicable(&'static str),
}

struct Geometry {
    near_spacing: i128,
    far_spacing: i128,
    thickness: i128,
    dk: f64,
}

impl Geometry {
    /// Require both sides to fit the model, checking ratios exactly before converting to floats.
    fn from_stack(model: &Stripline, inputs: &ResolvedStackInputs) -> Result<Self, Refusal> {
        let [front, back] = inputs.reference_spans.as_slice() else {
            return Err(Refusal::NotApplicable("stripline requires two reference spans"));
        };
        match (model, inputs.topology) {
            (Stripline::Symmetric, Topology::SymmetricStripline) | (Stripline::Asymmetric, Topology::AsymmetricStripline) => (),
            _ => return Err(Refusal::NotApplicable("stack geometry does not match the selected stripline model")),
        }
        let (front, back) = (i128::from(front.dielectric_thickness_nm), i128::from(back.dielectric_thickness_nm));
        let (near, far) = (front.min(back), front.max(back));
        let t = i128::from(inputs.signal_copper_thickness_nm);
        if matches!(model, Stripline::Symmetric) && near != far {
            return Err(Refusal::OutOfRange("symmetric stripline requires equal dielectric heights"));
        }
        if near <= 0 || far > 2 * near || t < 0 {
            return Err(Refusal::OutOfRange("stripline requires positive gaps, far/near height ≤ 2, and non-negative copper thickness"));
        }
        let near_spacing = 2 * near + t;
        let far_spacing = 2 * far + t;
        // Cohn (1954), pp. 52–57: finite strip thickness up to one quarter of plane spacing.
        if 4 * t > near_spacing {
            return Err(Refusal::OutOfRange("copper thickness exceeds one quarter of the nearer reflected plane spacing"));
        }
        if !(1_000_000..=128_000_000).contains(&inputs.dk_millionths) {
            return Err(Refusal::OutOfRange("stripline requires 1 ≤ Dk ≤ 128"));
        }
        Ok(Self { near_spacing, far_spacing, thickness: t, dk: f64::from(inputs.dk_millionths) / 1e6 })
    }

    /// Intersect both model width ranges in whole nanometers with the command's width ceiling.
    /// Finite thickness uses only the widely spaced edges (wide strip) branch: Hammood (2012), Eqs. (9)–(11).
    fn width_bounds(&self) -> Result<(i64, i64), Refusal> {
        let percent = if self.thickness == 0 { 5 } else { 35 };
        let low = (percent * self.far_spacing + 99) / 100;
        let high = (2 * self.near_spacing).min(i128::from(MAX_CENTER_NM));
        if low > high {
            return Err(Refusal::OutOfRange("no whole-nanometer width falls within both stripline spans' model ranges"));
        }
        Ok((low as i64, high as i64))
    }

    /// A pair of halves adds capacitance, not impedance; the harmonic mean also
    /// reproduces the centred case when both dielectric heights are equal.
    fn impedance(&self, width: i64) -> f64 {
        let term = |spacing: i128| centered_impedance(width as f64 / spacing as f64, self.thickness as f64 / spacing as f64, self.dk);
        let near = term(self.near_spacing);
        if self.near_spacing == self.far_spacing {
            return near;
        }
        let far = term(self.far_spacing);
        2.0 / (near.recip() + far.recip())
    }

    /// Outside the chosen geometric envelope or inversion bracket, return no estimate.
    fn evaluate(&self, inputs: &ResolvedStackInputs) -> Result<(i64, f64), Refusal> {
        let (low, high) = self.width_bounds()?;
        match inputs.mode {
            CalculationMode::Forward => {
                let width = inputs.width_nm.ok_or(Refusal::NotApplicable("missing trace width"))?;
                if !(low..=high).contains(&width) {
                    return Err(Refusal::OutOfRange("width / plane spacing is outside the stripline model range"));
                }
                Ok((width, self.impedance(width)))
            }
            CalculationMode::InverseWidth => {
                let target = inputs.target_z0_milliohm.ok_or(Refusal::NotApplicable("missing target impedance"))? as f64 / 1_000.0;
                self.inverse_width(low, high, target)
            }
            CalculationMode::InverseGap => Err(Refusal::NotApplicable("single-ended stripline does not solve differential gap")),
        }
    }

    /// Bisect the decreasing model and compare both whole-nanometer widths at the crossing.
    fn inverse_width(&self, mut low: i64, mut high: i64, target: f64) -> Result<(i64, f64), Refusal> {
        if target < self.impedance(high) || target > self.impedance(low) {
            return Err(Refusal::OutOfRange("target impedance is outside the stripline model's supported width range"));
        }
        while high - low > 1 {
            let mid = low + (high - low) / 2;
            if self.impedance(mid) >= target {
                low = mid;
            } else {
                high = mid;
            }
        }
        let (a, b) = (self.impedance(low), self.impedance(high));
        let (width, z) = if (b - target).abs() < (a - target).abs() { (high, b) } else { (low, a) };
        if (z - target).abs() > TARGET_TOLERANCE * target {
            return Err(Refusal::Quantization);
        }
        Ok((width, z))
    }
}

/// Cohn's exact conformal mapping at t = 0, otherwise the wide-strip fringe
/// capacitance factor (Cohn 1954; Hammood 2012, Eqs. (9)–(11)). Inputs are W/B and t/B.
pub(super) fn centered_impedance(width_ratio: f64, thickness_ratio: f64, dk: f64) -> f64 {
    let scale = VACUUM_IMPEDANCE_OHM / (4.0 * dk.sqrt());
    if thickness_ratio == 0.0 {
        let arg = PI * width_ratio / 2.0;
        // K(k)/K(k') = AGM(1,k)/AGM(1,k'). Evaluate both moduli directly.
        return scale * agm_one(arg.cosh().recip()) / agm_one(arg.tanh());
    }
    let q = thickness_ratio;
    let s = 1.0 - q;
    let fringe = (2.0 * s.recip().ln_1p() - q * (q * (2.0 - q) / (s * s)).ln()) / PI;
    scale * s / (width_ratio + fringe)
}

/// Within the width envelope the positive moduli converge to f64 precision within 12 steps.
fn agm_one(mut b: f64) -> f64 {
    let mut a = 1.0;
    for _ in 0..12 {
        (a, b) = ((a + b) / 2.0, (a * b).sqrt());
    }
    a
}
