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

## Net-class lifecycle and native storage

- Renaming a net class keeps every UUID-keyed insulation requirement intact.
- Deleting a net class referenced by an insulation requirement is refused until
  the requirement is cleared.
- Records are stored lazily in `project.json` under `insulation_requirements`
  using `pcbcraft-project/79`. Projects without insulation requirements omit the
  field and retain their existing project format and bytes. See
  [native project storage](native-project-storage.md).
