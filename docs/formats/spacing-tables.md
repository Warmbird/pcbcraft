# User-supplied spacing tables (`pcbcraft-spacing-table/1`)

PCBCraft defines a versioned JSON format for insulation clearance, creepage, rated impulse,
rationalised voltage, and altitude correction tables. **PCBCraft ships no spacing table values
from IEC, IPC, or other paid standards.** The loader reads a user-supplied file or payload and
returns `NotSupplied` when none is provided.

`pcbcraft_engine::board::spacing_tables` validates and orders rows and computes the SHA-256
digest. `pcbcraft_storage::spacing_tables` provides a bounded native file reader.

### Case-A air-clearance sizing

`pcbcraft_engine::board::insulation_clearance::derive` accepts the loaded table and resolved
inputs for one pair. No table returns `NotSupplied`. Supply the maximum applicable frequency
and reference altitude in metadata, the complete inhomogeneous-field peak series (including
intermediate rows), and impulse distances for the applicable pollution degree and surface.
An explicit surface series replaces the generic one, including its voltage limits. Supply any
printed-wiring exceptions in that series. For reinforced insulation the caller also provides
the preferred impulse series and multiplier in ppm. The next preferred value applies on an
exact match; otherwise the multiplier applies. The peak always uses that multiplier for reinforcement.

Use the declared insulation type and overvoltage category directly. Convert a present
integer pollution degree with `Into`; resolve missing inputs before sizing. Supply
`Reinforcement` only for reinforced insulation. A double declaration alone does not
specify how to assess its barriers and returns `UnresolvedDoubleInsulation`.

The engine rounds impulse and altitude up to the first covering row. It interpolates peak
clearance linearly, rounding up to whole nm (below the first row it uses that row), then applies
the altitude factor to the larger distance, rounding up again. Missing coverage above a series
is an error. The result names the method and coverage and identifies the dataset digest,
synthetic flag and contributing rows.
The user is responsible for table completeness and applicability. This is not a board check,
creepage measurement or compliance verdict. It does not change authored declarations or add
GUI table selection.

### Creepage sizing for a resolved pair

`pcbcraft_engine::board::insulation_creepage::derive` uses the supplied `creepage` series
for the exact surface and pollution degree, matching the material group unless the series
is material-independent. Supply positive working RMS millivolts across the pair, a known
frequency (zero for DC), and the separately derived positive clearance requirement for
that insulation type. Do not use measured copper spacing as the clearance input.

At or below the first voltage it takes the first row. Between rows it interpolates linearly
and rounds up to whole nanometres. Functional, basic and supplementary use that value;
reinforced needs a project multiplier above unity in parts per million, rounded up again.
The result is at least the supplied required clearance. Double insulation needs separate
resolution. Missing data, PD4, absent or exceeded frequency coverage and voltages above
the final row return errors, not passing results. The caller must establish applicability
and completeness of the series. The report identifies the input, checksum, synthetic flag
and bounding rows; it neither measures a surface path nor verifies compliance or changes
stored intent.

### Minimum groove width (dimension X)

`pcbcraft_engine::board::creepage::minimum_groove_width_nm` computes the IEC 60664-1:2007
§6.2 minimum groove width `X` from `PollutionDegree` (`PD1`: 0.25 mm, `PD2`: 1.0 mm, `PD3`:
1.5 mm) and the pair's positive `required_clearance_nm` (not measured copper spacing).
Strictly below 3 mm, `X` is reduced to `ceil(required_clearance_nm / 3)` when smaller,
rounded up to whole nanometres so a narrower groove never qualifies. `PollutionDegree::Four`
and nonpositive clearances return `None` rather than substituting a default or zero. This
helper supplies the groove-width threshold only; bridging narrow slots during surface-path
measurement remains separate follow-up work.

## Top-level structure and limits

A spacing table document is a UTF-8 JSON object with:

- `format`: exact string `"pcbcraft-spacing-table/1"`.
- `metadata`: required `TableMetadata` object:
  - `id`: short identifier (1–80 characters, trimmed, no control characters).
  - `standard`: standard identifier the user transcribed from (for example, an organisation's licensed
    copy of an insulation standard, or `"SYNTHETIC-TEST"` for test data).
  - `edition`: edition or amendment label (1–80 characters).
  - `table_version`: positive integer (`>= 1`) identifying the user's schema/data revision.
  - `synthetic`: boolean (`true` for invented/non-standard test datasets, `false` for user-transcribed
    datasets; defaults to `false` when omitted).
  - `max_frequency_hz`: optional positive integer upper frequency applicability bound in whole hertz
    (`1..=1_000_000_000_000_000`).
  - `reference_altitude_m`: optional baseline altitude in whole metres (`0..=100_000`).
  - `source`: offline provenance object (`document`, optional `revision`, optional `locator`), using the
    same validation rules as [board materials](../pcb/board-materials.md).
- One or more of the six optional table-family arrays (at least one table must be non-empty):
  1. `rated_impulse` — rated impulse withstand voltage (`rated_impulse_v`) by line-to-neutral RMS
     voltage band (`max_line_to_neutral_rms_v`) and `overvoltage_category` (`"I"`, `"II"`, `"III"`, `"IV"`).
  2. `impulse_clearance` — minimum air clearance (`clearance_nm`) by `rated_impulse_v`,
     `field_condition` (`"inhomogeneous"` or `"homogeneous"`), `pollution_degree` (`"PD1"`..`"PD4"`),
     and optional `surface` (`"printed_wiring"` or `"other"`).
  3. `rationalised_voltages` — rationalised line-to-line (`rationalised_line_to_line_v`) and optional
     line-to-earth (`rationalised_line_to_earth_v`) voltages by supply `system`, `nominal_rms_v`, and
     optional `nominal_line_to_neutral_v`. The case-sensitive `system` values are
     `single_phase_two_wire`, `single_phase_three_wire`, `three_phase_three_wire`,
     `three_phase_four_wire`, and `dc` (not `DC`).
  4. `creepage` — minimum creepage distance (`creepage_nm`) by `rms_v`, `pollution_degree`,
     `surface`, and optional `material_group` (`"I"`, `"II"`, `"IIIa"`, `"IIIb"`; required for `"other"`
     surfaces and consistent within each `(surface, pollution_degree)` pair).
  5. `steady_state_clearance` — minimum air clearance (`clearance_nm`) by recurring or steady-state
     `peak_v` and `field_condition`.
  6. `altitude_factors` — clearance altitude multiplication factor (`factor_ppm`, where `1_000_000`
     equals `1.000000×`) by `altitude_m`.

### Exact integer units and bounds

All numeric fields use exact integers (floating-point tokens such as `1.0` are rejected):

- Voltages (`*_v`): whole volts, `1..=10_000_000`.
- Distances (`clearance_nm`, `creepage_nm`): whole nanometres, `1..=1_000_000_000` (1 nm to 1,000 mm / 1 m).
- Altitudes (`altitude_m`, `reference_altitude_m`): whole metres, `0..=100_000`.
- Altitude factors (`factor_ppm`): parts per million, `1_000_000..=100_000_000` (`1.0×` to `100.0×`).
- Payload size limit: `MAX_TABLE_BYTES = 1_048_576` (1 MiB), enforced both before parsing and on
  native file reads via bounded `Read::take(MAX_TABLE_BYTES + 1)`.
- Row limit: `MAX_ROWS_PER_TABLE = 512` per table family.

### Per-row provenance

Every row carries a required `provenance` object:

- `clause`: clause or table citation label (1–80 characters).
- `row_ref`: unique row identifier within its table family (1–80 characters), reported in validation
  diagnostics.
- `note`: optional short note (1–200 characters).

## Validation, canonicalization and checksum

The loader reads `format` before applying the strict version-specific schema. An unknown
version returns `UnsupportedFormat` even if it adds new fields. Malformed JSON returns
`Syntax` with a parser location, not a table or row index. For valid JSON that fails row
decoding, `CorruptedRow` identifies the family and zero-based input index.

Loading a table set rejects:

- Unknown fields, explicit `null` values on optional fields, singleton enum maps, float tokens for
  integer fields, and duplicate JSON keys.
- Out-of-range voltages, distances, altitudes, factors, or invalid `provenance` strings.
- Duplicate `provenance.row_ref` identifiers or duplicate logical keys within any table family.
- Monotonicity and cross-column violations:
  - Distances, impulse voltages, rationalised voltages, and altitude factors must be non-decreasing
    as voltage, altitude, overvoltage category, pollution degree, or material-group severity increases.
    Compare even sparse pairs where several inputs increase together and none decrease:
    voltage and category for rated impulse, voltage and pollution degree within a field condition
    for impulse clearance, and voltage, pollution degree and material severity within a surface
    for creepage. Omitted material groups apply to every group. Equal inputs alone do not
    order general and surface-specific clearances.
  - At matching voltage and pollution degree, `homogeneous` air clearance must not exceed
    `inhomogeneous` air clearance. For impulse clearance, rows without `surface` participate
    in voltage, pollution and field comparisons for both surfaces. Two different explicit
    surfaces are not compared with each other.
  - Within each supply system, compare line-to-line and supplied line-to-earth values only
    across strictly increasing nominal RMS voltages, regardless of neutral presence. Equal-RMS
    rows are unordered for these checks; each still constrains all higher RMS bands. Where both
    rows supply line-to-neutral voltage, independently check earth values in line-to-neutral order.
  - In `rationalised_voltages`, `nominal_line_to_neutral_v <= nominal_rms_v` and
    `rationalised_line_to_earth_v <= rationalised_line_to_line_v`.

Every valid table set is sorted into canonical key order and hashed with SHA-256 over its compact
canonical JSON encoding. The resulting 64-character lowercase hex digest is invariant to input row
ordering and changes if any value, metadata field, or provenance field is modified.
`encode()` prefers pretty JSON but uses compact JSON when indentation would exceed 1 MiB.
It appends a newline only if the result still fits.

## Missing tables

- Calling `LoadedSpacingTableSet::load_optional(None)`, `require_supplied(None)`, or
  `pcbcraft_storage::spacing_tables::load_optional_file(None)` returns `NotSupplied`.
- Partial table sets are allowed; querying an omitted family via `LoadedSpacingTableSet::require_table`
  returns `TableNotSupplied` naming the missing table family and table-set `id`.

## Synthetic example

The example below uses **invented synthetic numbers** solely to illustrate the JSON structure. It
does not contain values from any published standard.

```json
{
  "format": "pcbcraft-spacing-table/1",
  "metadata": {
    "id": "synthetic-example-v1",
    "standard": "SYNTHETIC-EXAMPLE",
    "edition": "ed1-synthetic",
    "table_version": 1,
    "synthetic": true,
    "reference_altitude_m": 1500,
    "source": {
      "document": "Invented synthetic example (not a published standard)"
    }
  },
  "creepage": [
    {
      "rms_v": 111,
      "pollution_degree": "PD2",
      "surface": "printed_wiring",
      "creepage_nm": 456000,
      "provenance": {
        "clause": "S.4",
        "row_ref": "SYN-CR-1"
      }
    }
  ],
  "altitude_factors": [
    {
      "altitude_m": 1500,
      "factor_ppm": 1000000,
      "provenance": {
        "clause": "S.A2",
        "row_ref": "SYN-AF-1"
      }
    },
    {
      "altitude_m": 2750,
      "factor_ppm": 1123000,
      "provenance": {
        "clause": "S.A2",
        "row_ref": "SYN-AF-2"
      }
    }
  ]
}
```
