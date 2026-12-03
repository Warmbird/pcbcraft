# Coated microstrip grid: estimate vs 2-D field solution (#257)

This branch holds data only. Nothing in it builds or runs in CI.

| File | What it is |
|---|---|
| `GRID.csv` | 405 grid points plus one off-grid control: 2-D FEM, the estimate, and the error |
| `STEPS.csv` | 135 paired steps (81 width, 54 cover): the FEM step and the estimate's step |
| `CONVERGENCE.csv` | mesh-refinement check: 38 points at n=128 and n=256, plus three worst-point solves |
| `coated_microstrip_reference.py` | Decimal reference script of the revised estimator formula |
| `estimate_grid.py` | recomputes `Z0_A` in `GRID.csv` from the reference script and prints the worst error per W/h |
| `SHA256SUMS` | sha256 of the six files above |

All lengths are in units of the substrate height h. S is the substrate Dk and K the cover Dk. c is the cover thickness above the copper, so the planar cover top is at h + t + c. Impedances are in ohms.

## Error definition

Every error percentage is relative to the reference value:
- in `GRID.csv`, `err_A_% = 100 × (Z0_A − Z0_fem) / Z0_fem`; `err_B_%` and `err_HJbare_%` are defined the same way against their own FEM;
- in `STEPS.csv`, `A_err_pct = 100 × (A / FEM − 1)`, where A and FEM are steps, so the percentage is relative to the FEM step, not to Z0;
- in `CONVERGENCE.csv`, `change_n256_vs_n128_% = 100 × (Z0_n256 − Z0_n128) / Z0_n128`.

A bound r on |estimate − FEM| / FEM gives the interval [z/(1+r), z/(1−r)] for an estimate z.

## Grid

S ∈ {3.5, 4.2, 4.8}, K ∈ {3.0, 3.5, 4.2}, W/h ∈ {0.5, 1, 1.5, 2, 3}, t/h ∈ {0.02, 0.06, 0.125} and c/h ∈ {0.05, 0.125, 0.25}: 405 points. The control row (note `regression`) is S 4.2, K 3.8, W/h 2, t/h 0.05, c/h 0.1. It is excluded from every statistic.

## `GRID.csv` columns

| Column | Meaning |
|---|---|
| `S`, `K`, `W/h`, `t/h`, `c/h` | the geometry |
| `Z0_fem` | 2-D FEM, coated, n=128 (the reference) |
| `Z0_fem_half` | the same solve at n=256; filled only at the 38 refined points |
| `Z0_A` | the estimate: Hammerstad–Jensen (1980) with the thickness-corrected width, plus the exponential cover interpolation |
| `Z0_B` | a hybrid for comparison only: the bare Hammerstad–Jensen impedance times the Bahl–Stuchly coated/bare ratio at drawn W, t = 0 and cover depth t + c. It is not proposed. |
| `err_A_%`, `err_B_%` | the error of A and B against `Z0_fem` |
| `Z0_fem_bare`, `Z0_HJ_bare`, `err_HJbare_%` | FEM without the cover, bare Hammerstad–Jensen with thickness correction, and its error |
| `halving_change_%`, `abs_halving_ohm` | n=256 vs n=128 at the refined points (the same values as in `CONVERGENCE.csv`) |
| `excluded_gt_0.1%` | 1 if the refinement change exceeded 0.1%; it is 0 everywhere |
| `note` | `regression` on the control row |

## `STEPS.csv` columns

- `kind` is `width` or `cover`.
  - A width step is Z(W/h = 1) − Z(W/h = 1.5), at `fixed_c`.
  - A cover step is Z(c/h = 0.05) − Z(c/h = 0.25), at `fixed_w`.
- `t` is t/h.
- `FEM` is the FEM step.
- `A` and `B` are each model's step. `*_err_ohm` is the model step minus the FEM step, and `*_err_pct` is defined above.
- `excluded` is 0 everywhere.

## Estimates

`Z0_A` comes from `coated_microstrip_reference.py`, a high-precision Decimal script of the revised formula, not from Rust code. The Rust implementation follows on the command branch and is tied to these values by a test. `python3 estimate_grid.py` recomputes every `Z0_A` from the script; the largest relative difference is about 2e-16, which is float printing.

## FEM method

- 2-D quasi-static and lossless, on the symmetric half-section.
- P1 triangles on a graded tensor mesh, densest at the strip edge and the substrate top.
- The ground plane and the outer box, at 128 h, are at 0 V. The rectangular strip is at 1 V.
- The cover is planarised: a flat top at h + t + c across the full width.
- C = 2 ε0 vᵀKv. Z0 = 1/(c0 √(C_air · C)), with air and dielectric solved on the identical mesh.
- At grading n = 128 the mesh has 161,700 unknowns; at n = 256 it has 646,729.
- The refinement check tests resolution at a fixed box size. It does not test open-boundary error, and there is no Richardson extrapolation.

## `CONVERGENCE.csv`

The first 38 rows are the 32 corners of the box (both extremes of every axis), five seeded interior points and the control. Their impedances are printed to 6 decimals, as in `GRID.csv`.

The last three rows (`worst-point P1..P3`) are fresh solves at the worst estimate error for W/h 1, 1.5 and 2 (all at S 4.8, K 4.2). Their impedances are unrounded. Their n=128 values reproduce `GRID.csv` to its 6 decimals. For these rows `err_A_n128_%` and `err_A_n256_%` give the estimate's error against each mesh. At n=256 the error decreases at all three points: P1 goes from +1.99504% to +1.96858%, P2 from +1.01212% to +0.99671%, and P3 from +0.59453% to +0.58302%.

An n=512 solve of P1 was attempted. It stopped at the memory limit with no result, so its value is unknown (`attempted: memory cap`). P2 and P3 were not run at n=512. This checks these points and meshes only; it does not bound the error over the continuous domain.

| Column | Meaning |
|---|---|
| `S`, `K`, `W/h`, `t/h`, `c/h` | the geometry |
| `kind` | `corner`, `seeded`, `regression` (the control) or `worst-point P1..P3` |
| `Z0_n128`, `Z0_n256`, `Z0_n512` | the FEM Z0 at each mesh |
| `change_n256_vs_n128_%`, `abs_change_n256_vs_n128_ohm` | the refinement change |
| `change_n512_vs_n256_%` | empty: no n=512 result |
| `Z0_A`, `err_A_n128_%`, `err_A_n256_%` | the estimate and its error against each mesh (worst-point rows only) |

## Provenance

These files come from our sealed run, manifest sha256 `ff4eaa7e2f0d3fb72f3ab9f9489582a568b20f2b2e6812df2e00c2d59d3bed7e`.
- `STEPS.csv` is byte-identical to the sealed copy.
- `GRID.csv` differs from the sealed copy only in the note text of the control row.
