# Power rail overcurrent protection and back-feed paths

Two read-only electrical rules extend the [power tree](power-tree.md) to flag
unprotected external power connectors and diode or MOSFET body-diode back-feed
paths between distinct declared DC supply rails. Neither rule edits the project,
adds an undo step, or guesses device roles from reference prefixes or net names.

## Overcurrent protection (`power_protection`)

Checks that every populated external connector attached to a declared DC supply
rail has series overcurrent protection.

### Connector and protection identification

- **External connectors** are identified by pinned bundled connector symbols
  (`connector`, `header-3`, `header-4`, `header-6`, `header-8`, `header-2x3`)
  or an explicit boolean part field `pcbcraft:external-connector = true`
  (selected MPN `specifications` first, falling back to generic part
  `fixed_parameters`). Setting `pcbcraft:external-connector = false` opts a
  bundled connector out.
- **Overcurrent protection** is a fitted two-pin passive bundled `fuse` symbol
  or any fitted two-pin passive part with `pcbcraft:overcurrent-protection = true`.
  Parts marked Do Not Populate (DNP) do not provide protection.
- Declared `0 V DC` Earth return nets are skipped.
- Missing, stale (`needs_review`), AC, conflicting, or non-return-referenced
  rail voltages, invalid `pcbcraft:external-connector` field types, and DNP
  connectors are reported explicitly in `not_checked`.
- Each unprotected connector-to-rail connection emits one waivable `warning`
  finding (`power_protection/<component>/<rail>`).

## Back-feed paths (`back_feed`)

Traces directed conduction paths between distinct non-return supply rails
through diodes and MOSFET intrinsic body diodes.

### Device and path rules

- **Diodes** are identified by an explicit `SimulationModel::Diode` binding
  (using its ordered `[anode, cathode]` terminals) or pinned bundled diode
  symbols (`diode`, `schottky-diode`, `zener-diode`, `photodiode`: pin `2 -> 1`;
  `led`: pin `1 -> 2`).
- **MOSFET intrinsic body diodes** are traced for pinned bundled `pmos`
  (Drain `3 ->` Source `2`) and `nmos` (Source `2 ->` Drain `3`).
- **Series bridges**: fitted series `fuse` (or `pcbcraft:overcurrent-protection = true`)
  and bundled `ferrite-bead` parts are traversed as bidirectional hops, but a
  path is reported only when it includes at least one diode or body-diode hop
  (up to 8 hops total).
- Declared `0 V DC` Earth return nets are excluded, and paths never transit
  through a third supply rail.
- Each path emits one waivable `warning` finding (`back_feed/<from_rail>/<to_rail>`).
  When either endpoint rail lacks a valid current DC working voltage, an
  explicit `not_checked` entry is emitted instead.

## GUI, MCP, CLI, and waivers

- Both rules run automatically as part of `schematic.run_erc`, appear in the
  ERC dialog when active (with **Show** navigation and **Waive** / **Remove waiver**
  controls), and are printed by `pcbcraft-cli check --erc` (failing with exit
  code 3 under `--fail-on warning` unless waived).
- Waivers bind to the finding key and circuit fingerprint (component/rail
  identities, rail voltages, and path hops) and become stale (`changed`) if the
  circuit or rail voltage changes.