#!/usr/bin/env python3
"""Print the 200 synthetic reference rows using a Decimal transcription of H–J.

E. Hammerstad and Ø. Jensen, Accurate Models for Microstrip Computer-Aided
Design (1980), pp. 407–408, doi:10.1109/MWSYM.1980.1124303. The generator
uses the equations (not source code) and calculates the width correction via
exp/coth and the impedance via fractional powers in high-precision Decimal.
Run with Python 3.11+; no network, imports from PCBcraft, or dependencies.
"""

from decimal import Decimal as D, localcontext

PI = D("3.1415926535897932384626433832795028841971693993751058209749445923")
# 2022 CODATA vacuum impedance (ohms): https://physics.nist.gov/cgi-bin/cuu/Value?z0
VACUUM_IMPEDANCE_OHM = D("376.730313412")
HEIGHT_NM = 200_000
WIDTHS_NM = (
    2400, 3500, 5000, 7500, 10000, 15000, 22000, 33000, 47000, 68000,
    95000, 140000, 190000, 260000, 380000, 550000, 780000, 1100000,
    1600000, 2300000, 3300000, 4700000, 6800000, 10000000, 18000000,
)


def reference_impedance(width_nm, thickness_nm, dk_millionths):
    """Evaluate the published equations in a separate arithmetic implementation."""
    width = D(width_nm) / HEIGHT_NM
    thickness = D(thickness_nm) / HEIGHT_NM
    dielectric = D(dk_millionths) / 1_000_000
    exp_twice = (2 * (D("6.517") * width).sqrt()).exp()
    coth = (exp_twice + 1) / (exp_twice - 1)
    air_increment = thickness * (1 + 4 * D(1).exp() / (thickness * coth**2)).ln() / PI
    exp_root = (dielectric - 1).sqrt().exp()
    inverse_cosh = 2 / (exp_root + 1 / exp_root)
    u = width + air_increment * (1 + inverse_cosh) / 2
    a = 1 + ((u**4 + (u/52)**2).ln() - (u**4 + D("0.432")).ln()) / 49
    a += (1 + (u / D("18.1"))**3).ln() / D("18.7")
    b = D("0.564") * ((dielectric - D("0.9")) / (dielectric + 3))**D("0.053")
    effective = 1 + (dielectric - 1) * (1 + (1 + 10/u)**(-a*b)) / 2
    f = 6 + (2*PI - 6) / ((D("30.666") / u)**D("0.7528")).exp()
    return VACUUM_IMPEDANCE_OHM / (2 * PI) * ((f + (u*u + 4).sqrt()) / u).ln() / effective.sqrt()


def main():
    """Emit the oracle in deterministic thickness/Dk/width order."""
    with localcontext() as ctx:
        ctx.prec = 55
        print("height_nm,thickness_nm,dk_millionths,width_nm,z0_ohm")
        for thickness in (1, 35000):
            for dk in (1_000_000, 2_200_000, 4_200_000, 127_900_000):
                for width in WIDTHS_NM:
                    value = reference_impedance(width, thickness, dk)
                    print(f"{HEIGHT_NM},{thickness},{dk},{width},{value:.17g}")


if __name__ == "__main__":
    main()
