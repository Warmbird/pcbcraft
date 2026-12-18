# ERC power and ground nets

The `power_nets` rule in the ERC registry (`crates/engine/src/erc/power_nets.rs`)
checks that every connected net with power inputs has something that supplies
it and flags distinct supply rails wired together. `schematic.run_erc` runs it with the other rules, from the schematic editor
(**Analyze → ERC**) and from MCP alike; the same revision gives the same
findings, and a run never changes the project, its revision or its undo history.

> **Scope and status:** this covers `power_input_not_driven`, `shorted_supplies`
> and explicit external power source declarations on nets or connector pins.
> Case-only name clashes across rails, unplaced units with
> power pins, net-tie exceptions and rail voltage fit remain follow-up work
> under [#47](https://github.com/tangency-labs/pcbcraft/issues/47).

## Supply identity

Supply identity comes only from the effective electrical type each pin declares
in its library definition ([symbol library format](../libraries/symbol-library.md)),
including any selected alternate pin function, and from explicit authored
external-source declarations—never from a symbol's drawing or display name:

- a `power_in` pin consumes a supply;
- a `power_out` pin, such as a regulator output, supplies its net;
- an ordinary power symbol (a definition with an explicit power behavior, named
  by its component's Value, see [net labels](net-labels.md)) **labels** the
  global rail without supplying it. Its own terminal is excluded from consumers
  (so a bare power symbol on a passive net does not self-flag), does not mark
  the net supplied, and cannot host an external power source declaration;
- a passive connector pin alone does not supply its net;
- an explicit **external power source** declaration on a persistent net or a
  logical component pin (such as a passive connector pin) marks that rail
  externally supplied with a recorded reason. It is stored as authored project
  metadata, never as a fake part.

## `power_input_not_driven` (warning)

A connected net that carries at least one `power_in` pin and neither a
`power_out` pin nor an active external power source declaration gives one
`warning`. The finding names the rail (`net`, as the Net Inspector shows it),
includes a `message` explaining that the rail can be driven by a `power_out`
pin or cleared with an explicit external-supply marker when powered externally,
and lists every `power_in` pin on the rail with each place it is drawn so
**Analyze → ERC** and MCP can navigate straight to it. A logical pin drawn on
several units of one part is listed once.

A `power_in` pin that is on no wired or named net—including bare stacked pins in
format-7+ symbols with no wire or net label—is left to the
[no-connect check](no-connect-markers.md), which reports it as unconnected.

## `shorted_supplies` (error)

Joining two or more distinct power-symbol Values on one resolved net (for
example, wiring `+5V` to `+3V3`) produces one error. Repeated symbols for the
same supply are fine. Only explicit power symbols declare these names, not
ordinary labels, pin names or component text. The finding lists the sorted
`names` and identifies each reported symbol's `supply`. Separate the rails;
adding an external source clears only an undriven warning, never a short.

## Explicit external power sources

In the ERC dialog, choose **Mark externally supplied** on an undriven rail,
confirm the displayed attachment, enter a reason and choose **Add external source**.
The marker attaches to the persistent net when available, otherwise to the first
reported power input. To attach it to a connector pin instead, use the pin target
below. Rerun ERC to list declarations and use **Remove external source** to clear one.

Use `schematic.set_external_power_source` (with `expected_revision`, `target`
and `reason`) to declare, update or remove an external supply in one undoable
step:

- **Net target:** `{"kind": "net", "net": "<persistent net UUID>"}` attaches the
  declaration to an active net in the project's net registry.
- **Pin target:** `{"kind": "pin", "part": "component-N", "terminal": "1"}`
  attaches the declaration to a placed logical pin (for example a passive
  connector pin), without requiring net promotion. Ordinary power symbols and
  `no_connect` pins are refused.
- **Reason:** trimmed single-line text of 1–200 characters (for example
  `"bench supply"`), or `null` to remove an existing declaration.

Setting an unchanged declaration or removing an absent one is a no-op. If a
declared net is later retired or disconnected, or a declared component/pin is
later disconnected or deleted, the project still opens and saves; the report
lists the declaration with `active: false`, it supplies no rail, and it can
always be removed via `reason: null` or **Remove external source** in the ERC
dialog.

Declarations are saved in `project.json` under `external_power_sources`
(omitted when empty) and restored verbatim across split-folder and packed `.pc`
saves; see [native project storage](../formats/native-project-storage.md#external-power-sources).

## Report shape

The rule's result is `{"power_nets_check": ...}` with `project`, `revision`,
`findings`, `total_findings`, `error_count`, `warning_count`, `nets_checked`
(connected nets with at least one consuming `power_in` pin or power symbol), `external_sources`,
`total_external_sources` and `truncated`.

Each finding has:

- `key`: `power_nets/<kind>/net/<net uuid>` when the net registry names the
  net, otherwise `power_nets/<kind>/terminal/component-<ordinal>/<pin>` from the
  net's first logical pin. Keys never depend on report order.
- `rule`, `kind`, `severity` (`warning` for `power_input_not_driven`,
  `error` for `shorted_supplies`).
- `net_id` (when assigned), `net` and `message` (naming the rail and remedy).
- `total_members`, `members_truncated` and `members`: the named pins, each with
  `part`, `reference`, `terminal`, optional effective `name` and `appearances`.

Each entry in `external_sources` (in canonical target order) has:

- `key`: `power_nets/external_source/net/<uuid>` or
  `power_nets/external_source/terminal/<part>/<terminal>`.
- `target` (`{"kind":"net","net":...}` or `{"kind":"pin","part":...,"terminal":...}`)
  and `reason`.
- `active` (`true` when the target currently resolves to a connected electrical
  net, `false` otherwise).
- optional `net_id`, `net`, `reference`, `pin_name`, and navigable
  `appearances`.

At most 256 findings, 64 pins per finding and 256 external power sources are
listed; the totals stay exact and `truncated` says when a list is cut.
