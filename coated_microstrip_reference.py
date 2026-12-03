#!/usr/bin/env python3
"""Print planarised coated microstrip reference rows in high-precision Decimal.

Combines Hammerstad–Jensen (1980), pp. 407–408, doi:10.1109/MWSYM.1980.1124303,
with the estimator's two-material exponential interpolation (coefficient 1.55).
These are implementation checks, not independent physical reference values.
Run with Python 3.11+; no network, imports from PCBcraft, or dependencies.
"""

from decimal import Decimal as D, localcontext

PI = D("3.1415926535897932384626433832795028841971693993751058209749445923")
# 2022 CODATA vacuum impedance (ohms): https://physics.nist.gov/cgi-bin/cuu/Value?z0
VACUUM_IMPEDANCE_OHM = D("376.730313412")
DECAY_RATE = D("1.55")

CASES = (
    # (topology, height_nm, thickness_nm, substrate_dk, cover_nm, cover_dk, width_nm)
    # Primary FEM cross-check geometry (400 um trace, 200 um h, 10 um Cu, Dk 4.2, 20 um mask Dk 3.8)
    ("surface_microstrip", 200_000, 10_000, 4_200_000, 20_000, 3_800_000, 400_000),
    # Exact 0.5x and 0.25x geometric scaling of the primary geometry
    ("surface_microstrip", 100_000, 5_000, 4_200_000, 10_000, 3_800_000, 200_000),
    ("surface_microstrip", 50_000, 2_500, 4_200_000, 5_000, 3_800_000, 100_000),
    # Air-equivalent cover (Dk = 1.0) reproduces bare Hammerstad-Jensen exactly
    ("surface_microstrip", 200_000, 35_000, 4_200_000, 20_000, 1_000_000, 350_000),
    # FR-4 substrate with several planarised cover thicknesses and permittivities
    ("surface_microstrip", 200_000, 35_000, 4_200_000, 15_000, 3_300_000, 150_000),
    ("surface_microstrip", 200_000, 35_000, 4_200_000, 25_000, 3_800_000, 320_000),
    ("surface_microstrip", 200_000, 35_000, 4_200_000, 50_000, 4_000_000, 320_000),
    ("surface_microstrip", 200_000, 35_000, 4_200_000, 100_000, 4_500_000, 320_000),
    # Low-Dk substrate and upper bound on planarised cover permittivity
    ("surface_microstrip", 254_000, 18_000, 2_200_000, 25_000, 2_650_000, 750_000),
    ("surface_microstrip", 200_000, 1_000, 4_200_000, 100_000, 10_000_000, 500_000),
    # Narrow and wide trace limits under thin cover
    ("surface_microstrip", 200_000, 17_500, 3_660_000, 20_000, 3_800_000, 20_000),
    ("surface_microstrip", 200_000, 17_500, 3_660_000, 20_000, 3_800_000, 2_000_000),
)


def reference_impedance(height_nm, thickness_nm, substrate_dk, cover_nm, cover_dk, width_nm):
    """Evaluate coated microstrip impedance and effective Dk in high-precision Decimal."""
    h = D(height_nm)
    width = D(width_nm) / h
    thickness = D(thickness_nm) / h
    cover = D(cover_nm) / h
    er_sub = D(substrate_dk) / 1_000_000
    er_cov = D(cover_dk) / 1_000_000
    exp_twice = (2 * (D("6.517") * width).sqrt()).exp()
    coth = (exp_twice + 1) / (exp_twice - 1)
    air_increment = thickness * (1 + 4 * D(1).exp() / (thickness * coth**2)).ln() / PI
    exp_root = (er_sub - 1).sqrt().exp()
    inverse_cosh = 2 / (exp_root + 1 / exp_root)
    u = width + air_increment * (1 + inverse_cosh) / 2
    a = 1 + ((u**4 + (u / 52) ** 2).ln() - (u**4 + D("0.432")).ln()) / 49
    a += (1 + (u / D("18.1")) ** 3).ln() / D("18.7")
    b = D("0.564") * ((er_sub - D("0.9")) / (er_sub + 3)) ** D("0.053")
    q1 = (1 + (1 + 10 / u) ** (-a * b)) / 2
    e_eff_bare = 1 + (er_sub - 1) * q1
    f_cov = 1 - (-DECAY_RATE * (thickness + cover)).exp()
    e_eff = e_eff_bare + (er_cov - 1) * (1 - q1) * f_cov
    f = 6 + (2 * PI - 6) / ((D("30.666") / u) ** D("0.7528")).exp()
    return VACUUM_IMPEDANCE_OHM / (2 * PI) * ((f + (u * u + 4).sqrt()) / u).ln() / e_eff.sqrt(), e_eff


def main():
    with localcontext() as ctx:
        ctx.prec = 55
        print("topology,height_nm,thickness_nm,substrate_dk,cover_nm,cover_dk,width_nm,z0_ohm,effective_dk")
        for row in CASES:
            topology, height_nm, thickness_nm, substrate_dk, cover_nm, cover_dk, width_nm = row
            z0, e_eff = reference_impedance(height_nm, thickness_nm, substrate_dk, cover_nm, cover_dk, width_nm)
            print(f"{topology},{height_nm},{thickness_nm},{substrate_dk},{cover_nm},{cover_dk},{width_nm},{z0:.17g},{e_eff:.17g}")


if __name__ == "__main__":
    main()
