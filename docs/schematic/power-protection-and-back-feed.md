# Power rail overcurrent protection and back-feed paths

Two read-only electrical rules extend the [power tree](power-tree.md) to flag
unprotected external power connectors and diode or MOSFET body-diode back-feed
paths between distinct declared DC supply rails. Neither rule edits the project,
adds an undo step, or guesses device roles from reference prefixes or net names.

Both checks accept a current DC voltage relative to Earth, an unstated reference
net or a declared 0 V DC Earth return. Conflicting class voltages on the reference
net are not an unstated return: the check reports `conflicting_reference_voltage`
in `not_checked`. Each rule lists up to 256 findings and 256 unchecked items;
the totals include entries omitted from the lists.

## Overcurrent protection (`power_protection`)

Checks that every populated external connector attached to a declared DC supply
rail has series overcurrent protection.

### Connector and protection identification

- **External connectors** are identified by pinned bundled connector symbols
  (`connector`, `header-3`, `header-4`, `header-6`, `header-8`, `header-2x3`)
  or an explicit boolean part field `pcbcraft:external-connector = true`
  (selected MPN `specifications`, or generic part `fixed_parameters` when
  no MPN is selected). Setting `pcbcraft:external-connector = false` opts a
  bundled connector out.
- **Overcurrent protection** is a fitted two-pin passive bundled `fuse` symbol
  or any fitted two-pin passive part with `pcbcraft:overcurrent-protection = true`.
  Parts marked Do Not Populate (DNP) do not provide protection.
- **How series protection is checked**:
  - A fitted series fuse isolates a connector from a driven supply rail
    (`power_out` on the far side of the fuse, up to 8 series fuse hops) even
    when power symbols or `power_in` loads share the fused net. A populated
    `power_out` driver on the connector's own net bypasses a side-branch fuse
    and still emits a finding.
  - On an undriven input rail with no `power_out` across the fuse, a series
    fuse to the board side protects the connector only when no other populated
    connector or `power_in` load shares the connector's unfused net.
  - Only direct connections to supply rails and series fuse hops are followed
    for `power_protection` (ferrite beads are not traversed), so a connector
    fed only through a ferrite bead—or through a fuse followed by a ferrite
    bead—does not appear in findings, `total_protected`, or `not_checked`.
- The power tree excludes `0 V DC` Earth returns without a populated driver
  or a populated rated input from the supplies checked here.
- Missing, stale (`needs_review`), AC, conflicting, or non-return-referenced
  rail voltages are reported in `not_checked` for both direct and series-fused
  connections. Multiple pins or fuse routes to the same rail count once per
  connector; a direct contact takes precedence. Invalid `pcbcraft:external-connector`
  field types and DNP connectors on a rail also appear in `not_checked`.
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
- Paths cannot revisit a net, cross a declared `0 V DC` Earth return, or pass
  through a third supply rail. A diode loop off a fuse-only route therefore
  does not qualify. This is a connectivity check, not a current simulation.
- Each ordered pair of rails with a conduction path emits one waivable
  `warning` finding (`back_feed/<from_rail>/<to_rail>`), reporting the shortest
  path found (and binding its waiver fingerprint to that reported path).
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