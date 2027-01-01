# Pairwise insulation requirements

Declare an insulation requirement between an unordered pair of distinct project
[net classes](net-classes.md) (such as two mains-referenced groups or a primary
and secondary class). Each record stores designer-authored intent and explicit
per-field provenance (`declared` or `missing`). No standard table data,
clearance/creepage derivation, or DRC verification runs in this layer, so every
report states `scope: "target_only"` and `verification: "unverified"`.

## Record fields and provenance

Each pairwise record is keyed by canonical sorted class UUIDs (`class_a < class_b`),
so authoring `(A, B)` and `(B, A)` address the same entry:

- `insulation` (required when declared): `functional`, `basic`, `supplementary`,
  `double`, or `reinforced`.
- `pollution_degree` (optional): integer `1`, `2`, `3`, or `4`.
- `material_group` (optional): `I`, `II`, `IIIa`, or `IIIb`.
- `overvoltage_category` (optional): `I`, `II`, `III`, or `IV`.

Omitted optional fields are omitted from storage, inspect as `null`, and report
`missing` in `provenance`. They are never filled with silent defaults or zero.

## In Rules

**Analyze → Rules → Insulation requirements** authors and inspects pairwise
requirements from either the schematic or PCB workspace; see
[net classes in the editors](../pcb/net-class-editor.md). It uses the same
shared commands as MCP, with revision checks, Undo/Redo, and explicit
unverified status.
**Measure surface paths** on that page shows the same
`creepage.measure_surface_paths` distance for the selected saved pair on each
outer face and, when a **Required creepage** is entered for the pair, the same
below-limit findings.

## Commands

- `creepage.set_requirement`: takes `expected_revision`, `class_a`, `class_b`,
  `requirement` (object, or `{}` / `null` to clear), and optional `dry_run`.
  Every nonempty object must name a valid `insulation` string. Optional fields
  may be `null` to indicate missing values; a null-only object is not a clear.
  Validates atomically in one Undo step; invalid inputs and stale revisions
  leave prior state and history untouched. Over MCP, repeated JSON keys in the
  request are refused with `invalid_params`.
- `creepage.inspect_requirements`: read-only inspection (available in read-only
  sessions) with no filter (all declared pairs), `class` (all pairs referencing
  one class), or both `class_a` and `class_b` (one pair, returning
  `requirement: null` with all-`missing` provenance when undeclared).
- `creepage.measure_surface_paths`: read-only measurement (available in
  read-only sessions) of the shortest path along the board surface between the
  copper of two declared classes, on one outer copper face at a time. Takes an
  optional `board`, an optional declared pair `class_a` and `class_b` (both or
  neither; neither measures every declared pair), an optional outer copper
  `layer` (omitted measures front and back), and optional `limits`: a list of
  `{class_a, class_b, required_creepage_nm}` for declared pairs, such as the
  pair's derived creepage distance after reinforcement and the clearance floor.
  Supply a positive signed 64-bit integer in nanometres, or enter the distance
  in **Required creepage** (use an explicit decimal `mm` value for lengths
  over 1 km). The derivation is not exposed as a command yet, and nothing is
  saved by measuring. Copper is the class's
  pads, tracks, arcs, vias and current pour islands on that face; copper lines
  and circular arcs are measured directly from exact geometry
  (`copper_tolerance_nm: 0`), while Board Outline arcs are approximated within
  `outline_tolerance_nm` (100 nm, including rounding). Outer and inner contours
  are classified on the true authored outline; a chord can meet that tolerance
  but touch or cross a nonadjacent edge or another outer contour (for example
  across a narrow notch or a narrow gap between board pieces), or enclose a
  disjoint piece. The measurement subdivides the affected arcs again before
  searching for a path. It refuses an outline that cannot be resolved within
  4,096 chords per arc and the measurement's step budget.
  The path runs straight when it stays on the board and otherwise bends around
  concave corners of the closed Board Outline. Each pair reports a `state` per
  face: `measured`, `no_copper` if either class has no copper on the board after
  clipping, or `no_surface_path` if both have copper but no connecting path
  (for example on separate board pieces). `copper_a` and `copper_b` count
  source items before clipping. A measurement reports `distance_nm` (whole
  nanometres, rounded down after absorbing sub-picometre floating-point noise
  at integer boundaries) and `route` (`direct` or `around_board_edge`). A face
  whose distance is below the pair's supplied limit adds one `findings` entry,
  for example "MAINS ↔ SELV on F.Cu: surface path 3 mm of 4 mm required
  creepage". This is a distance finding, not a compliance verdict
  (`verification: distance_finding_not_compliance_verdict`). Board cut-outs,
  slots and non-plated holes are not obstacles yet (`cut_outs_ignored` counts
  the inner outline contours left out), the path is not drawn, and pours are
  not kept back from the other class. A board without a closed outline,
  unfilled pours of a measured class, an undeclared pair, a non-outer layer, or
  a measurement over its fixed step bound are refused without a partial
  result.

## Net-class lifecycle and native storage

- Renaming a net class keeps every UUID-keyed insulation requirement intact.
- Deleting a net class referenced by an insulation requirement is refused until
  the requirement is cleared.
- Records are stored lazily in `project.json` under `insulation_requirements`
  using `pcbcraft-project/90`. Projects without insulation requirements omit the
  field and retain their existing project format and bytes. See
  [native project storage](native-project-storage.md).
