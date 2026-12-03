#!/usr/bin/env python3
"""Recompute the estimate column (Z0_A) of GRID.csv from coated_microstrip_reference.py.

Run from this directory with Python 3.11+ (standard library only):
    python3 estimate_grid.py
It evaluates the reference script's reference_impedance() at every GRID.csv row,
prints the largest relative difference from the Z0_A column, and prints the worst
error (estimate - FEM)/FEM at each W/h from the GRID.csv columns.
"""
import csv
from decimal import Decimal as D, localcontext

from coated_microstrip_reference import reference_impedance

H = 1_000_000  # substrate height in nm; every length below is scaled by it


def nm(ratio):
    return int(D(ratio) * H)


def dk(value):
    return int(D(value) * 1_000_000)


def main():
    rows = list(csv.DictReader(open("GRID.csv", newline="")))
    worst_diff = D(0)
    with localcontext() as ctx:
        ctx.prec = 55
        for r in rows:
            z, _ = reference_impedance(H, nm(r["t/h"]), dk(r["S"]), nm(r["c/h"]), dk(r["K"]), nm(r["W/h"]))
            diff = abs(z - D(r["Z0_A"])) / D(r["Z0_A"])
            worst_diff = max(worst_diff, diff)
    print(f"rows {len(rows)}; max |reference - Z0_A| / Z0_A = {float(worst_diff):.3e}")
    grid = [r for r in rows if not r["note"]]
    print(f"grid rows (note empty): {len(grid)}")
    for w in sorted({r["W/h"] for r in grid}, key=float):
        sub = [r for r in grid if r["W/h"] == w]
        m = max(sub, key=lambda r: abs(float(r["err_A_%"])))
        print(f"W/h {w}: {len(sub)} points, worst err_A {float(m['err_A_%']):+.4f}% "
              f"at S={m['S']} K={m['K']} t/h={m['t/h']} c/h={m['c/h']}")


if __name__ == "__main__":
    main()
