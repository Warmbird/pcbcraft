# Schematic diff

`pcbcraft-cli diff` compares two saved versions of one project and lists the
parts and pin-to-net connections that were added, removed or changed. Both
versions are opened as read-only previews. A preview may briefly probe an
existing folder lock, but it creates no lock, holds none while reading project
files, and does not recover an interrupted save or write project data. An older
save of unchanged content reports nothing. The diff adds no stored data and
changes no file format.

```sh
pcbcraft-cli diff OLD NEW [--json]
```

`OLD` and `NEW` are project folders, their `project.json` files, or `.pc` files.
For a relative path starting with `-`, use a spelling like `./--name`. The report
goes to stdout as text, or as one JSON object with `--json`.

- **0:** The report was printed, whether or not anything differs.
- **1:** An input could not be opened (the message names `OLD` or `NEW` and no
  report is printed), the project IDs differ, or netlist export or report output
  failed.
- **2:** The arguments are invalid.

```text
$ pcbcraft-cli diff old/ new/
Changed    R4       component-9    Value: 10k -> 22k
Changed    R4       component-9    Manufacturer part number: (none) -> RC0603FR-0710KL
Added      C7       component-14   100n
Connection R1       component-1    Pin 1: NET_A -> NET_B
Connection R1       component-1    Pin 2: NET_B -> NET_A
```

## Matching

Parts are matched by component ID (`component-N`), which each project keeps
for the life of a part. Positions and wire routing geometry are not compared, so
moving a symbol or rerouting a wire between the same pins reports nothing. Both
files must carry the same project ID; a copy of a project keeps its ID, and Save
As keeps it too.

Component IDs are project counters, so two copies edited separately can give the
same ID to different parts. The report doesn't merge such cases:

- A same-ID pair whose reference and symbol both differ is listed as
  `ambiguous`, with both identities and the reason the match is uncertain,
  instead of as edits. Ambiguous parts are excluded from pin-to-net comparison
  and from net pairing so unrelated nets are not matched through them.
- A removed part and an added part with the same reference and symbol stay
  separate rows, and each names the other as a `possible_match`.

Nets are paired across versions by persistent net ID first, then by identical
member-pin sets, then greedily by the largest number of shared member pins
(breaking ties by smallest union size, matching display name, and net order).
Renaming, adding or removing a net label without changing which pins connect
reports no connection differences.

## Rows

Part rows appear in component ID order, followed by pin-to-net connection rows
in component ID and terminal order. Each entry in `parts` has a `kind`:

| Kind | Fields | Meaning |
| --- | --- | --- |
| `added` | `component`, `reference`, `value`, optional `possible_match` | The part exists only in `NEW`. |
| `removed` | `component`, `reference`, `value`, optional `possible_match` | The part exists only in `OLD`. |
| `changed` | `component`, `reference` (in `NEW`), `property`, `label`, `old`, `new` | One property of a matched part differs. `old` or `new` is null when the property is absent on that side. |
| `ambiguous` | `component`, `reason`, `old` and `new`, each with `reference` and `symbol` | The same ID names what may be two different parts, with the reason the match is uncertain. |

A `changed` row's `property` is one of:

| Property | Compared value |
| --- | --- |
| `reference` | The designator. |
| `value` | The stored value. |
| `kind` | `part` or `power`. |
| `symbol` | The pinned symbol, as `library/id@revision`. |
| `unit:<unit>` | Placement by sheet ID and symbol ID, shown as `sheet / symbol-N`; sheet IDs are included when changed placements would otherwise look the same. Null when not placed. |
| `field:<field ID>` | An optional field's value, matched by its stored field ID, such as `manufacturer_part_number`. |
| `field_name:<field ID>` | The display name of a field present in both versions. Renaming a field is this one row, not a removal and an addition. |
| `attribute:<attribute>` | `true` or `false` for `do_not_populate`, `exclude_from_bom`, `exclude_from_board`, `exclude_from_simulation` or `exclude_from_position_files`. |

Each entry in `connections` describes one pin on a non-ambiguous matched part
whose net membership changed:

| Field | Meaning |
| --- | --- |
| `component` | The component ID (`component-N`). |
| `reference` | The designator in `NEW`. |
| `terminal` | The logical terminal number, as exported by the netlist. |
| `old` | The net's display name in `OLD`, or null (`(unconnected)` in text) when unconnected or unplaced. |
| `new` | The net's display name in `NEW`, or null (`(unconnected)` in text) when unconnected or unplaced. |

When a pin moves between two distinct unpaired nets that share the same display
name, `old` and `new` include the persistent net ID (or side-qualified net
ordinal when no persistent ID is present) so the two sides stay distinct.

The JSON object is
`{"format":"pcbcraft-schematic-diff/1","parts":[...],"connections":[...]}`. The
`format` tag names this report, not a saved document format. With no differences,
the text form is `No differences.` and both `parts` and `connections` are empty.

Graphics-only changes (moved symbols or rerouted wires), boards and layout, and
editor and MCP access are not part of this report.
