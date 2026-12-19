# Schematic diff

`pcbcraft-cli diff` compares two saved versions of one project and lists the
parts and pin connections that changed. Both versions are opened as read-only
previews. A preview may briefly probe an existing folder lock, but it creates no
lock, holds none while reading project files, and does not recover an interrupted
save or write project data. An older save of unchanged content reports nothing.
The diff adds no stored data and changes no file format.

```sh
pcbcraft-cli diff OLD NEW [--json]
```

`OLD` and `NEW` are project folders, their `project.json` files, or `.pc` files.
For a relative path starting with `-`, use a spelling like `./--name`. The report
goes to stdout as text, or as one JSON object with `--json`.

- **0:** The report was printed, whether or not anything differs.
- **1:** An input could not be opened (the message names `OLD` or `NEW` and no
  report is printed), the project IDs differ, the report exceeds 16,384 rows
  or 16 MiB, or netlist export or report output failed. The limits apply across
  all sections. The underlying netlist comparison has the same limits, including
  its notes. An oversized report is refused, not truncated.
- **2:** The arguments are invalid.

```text
$ pcbcraft-cli diff old/ new/
Changed    R4       component-9    Value: 10k -> 22k
Changed    R4       component-9    Manufacturer part number: (none) -> RC0603FR-0710KL
Added      C7       component-14   100n
```

## Matching

Parts are matched by component ID (`component-N`), which each project keeps
for the life of a part. Positions and drawing are not compared, so moving a
symbol reports nothing. Both files must carry the same project ID; a copy of a
project keeps its ID, and Save As keeps it too.

Component IDs are project counters, so two copies edited separately can give the
same ID to different parts. The report doesn't merge such cases:

- A same-ID pair whose reference and symbol both differ is listed as
  `ambiguous`, with both identities, their pin numbers and the reason the match is uncertain,
  instead of as edits.
- If both versions save an ID allocation watermark, the comparison looks in
  each version for a part, symbol or wire missing from the other version with
  an ID at or below the other version's watermark. A gap in both directions
  sets `possible_divergence` and prints a warning in text. Then a change to
  **either** the reference or the symbol makes a same-ID match ambiguous.
  This is a signal, not proof: Undo past a save can also cause gaps, and
  independently edited copies can reuse IDs without leaving gaps.
- A removed part and an added part with the same reference and symbol stay
  separate rows, and each names the other as a `possible_match`.

## Rows

Ordinary rows appear first, followed by a separate **Ambiguous matches**
section when needed. Each section is in component ID order. In text, the
ordinary part rows are followed by the [pin connection](#pin-connections)
rows, and the **Ambiguous matches** section, which comes last, holds the
ambiguous parts and then the ambiguous net pairings. Each row has a `kind`:

| Kind | Fields | Meaning |
| --- | --- | --- |
| `added` | `component`, `reference`, `value`, optional `possible_match` | The part exists only in `NEW`. |
| `removed` | `component`, `reference`, `value`, optional `possible_match` | The part exists only in `OLD`. |
| `changed` | `component`, `reference` (in `NEW`), `property`, `label`, `old`, `new` | One property of a matched part differs. `old` or `new` is null when the property is absent on that side. |
| `ambiguous` | `component`, `reason`, `old` and `new`, each with `reference`, `symbol` and `pins` | The same ID names what may be two different parts, with the reason the match is uncertain. |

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

The JSON object is
`{"format":"pcbcraft-schematic-diff/1","parts":[...],"ambiguous":[...],"possible_divergence":false,"connections":[...],"net_ties":[...]}`.
The `format` tag names this report, not a saved document format. With no
differences, the text form is `No differences.` and all arrays are empty.

## Pin connections

Each `connections` row identifies a matched `component`, its new `reference`,
and a `terminal` number. `old` and `new` describe the pin in each version:

- `{"state":"net","name":"CLK","side":"old","index":2}` names a net with its zero-based
  index in that version's netlist export. The side and index distinguish even
  nets with identical display names. Indices are not persistent IDs.
- `{"state":"unconnected"}` means the pin is placed but open.
- `{"state":"unplaced"}` means the pin exists but its unit is not placed.
- `{"state":"absent"}` means the symbol lacks that pin, for example before
  a revision added it.

```text
Connection R1       component-1    Pin 1: "CLK" [old #2] -> (unconnected)
```

The [netlist comparison](../formats/netlist-format.md#net-membership-changes)
pairs nets by persistent ID, then identical terminals, then shared terminals.
Renaming or adding labels or rerouting wires without changing connectivity
produces no pin rows. Ambiguous components contribute neither pairing evidence
nor connection rows. Added and removed parts have their own part rows.

When overlap alone decides a pairing and another candidate shared as many
terminals, `net_ties` lists the selected `old` and `new` nets and the alternative
`other_old` and `other_new` nets. Text lists the pairing under **Ambiguous
matches**, after any ambiguous parts. The pin
rows use the deterministic choice, not proof of which pin originally moved.
Boards and layout are not compared.
