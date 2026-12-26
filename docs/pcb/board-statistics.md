# Board statistics

**Analyze → Reports → Statistics** in PCB Layout lists the numbers a
fabrication quote asks for: board size and area, layer count, thickness, holes
by size, parts per side, pad, via and test point counts, and the smallest
features the board uses. It also shows assembly density, via spans and the
connections that still need routing. Click a smallest feature to close the
window and frame it on the board. Click an **Unrouted** row marked **View list**
to see the nets and terminal pairs, then **Back to figures** to return.
**Export file** saves the whole report as CSV or JSON.

The report states facts and checks nothing against a limit. Use
[design checks](../pcb-layout-workflow.md) and fabrication profiles for that.

## Command

`pcb.board_statistics` returns the same figures without changing the project,
its revision or Undo. It works headless and in the live editor.

| Parameter | Meaning |
| --- | --- |
| `board` | The board to report; optional while the project has one board. |
| `format` | Optional `csv` or `json`. The reply then also holds `file` with the `name`, `encoding` and `contents` the window would save. |

Lengths are in nanometres and areas in square nanometres. The CSV file uses
millimetres and square millimetres. Assembly density is a percentage in both.

`size`, `area_nm2`, `holes` and each entry of `smallest` are an object with
`value`. When the figure cannot be derived, `value` is `null` and `unavailable`
gives the reason, and the other figures are still reported. A `null` without a
reason means the board has nothing of that kind. The same `value` and
`unavailable` convention applies to part areas, percentages, via spans,
unrouted groups and their track widths. Teardrops can prevent both clearance
and unrouted checks. Before board setup, drilled pads have no copper
layers, so the annular ring is unavailable with that reason.

## How the figures are derived

| Figure | Rule |
| --- | --- |
| `size` | Bounding box of the Board Outline. |
| `area_nm2` | Board material inside the outline, less its cutouts. Arcs count exactly. Drilled holes are not subtracted. |
| `finished_thickness_nm`, `laminate_thickness_nm` | The thickness entered for the board, and the sum of its copper and dielectric layers when every one is specified. |
| `holes` | The holes the [drill files](../manufacturing/fabrication-mcp.md) hold, by plating and the size those files write, to 0.001 mm. Slots are counted apart, by width. |
| `counts.front_parts`, `counts.back_parts` | A part with at least one drilled or slotted pad is through-hole. Any other part with pads is surface-mount. Placements without copper pads, such as logos or the generic two-pin footprint, are counted apart. |
| `counts.test_points` | Pads and vias marked for an assembly or fabrication test, each counted once. |
| `smallest.track_width` | Narrowest straight or arc track. |
| `smallest.drill` | Smallest finished hole diameter or slot width, plated or not. |
| `smallest.annular_ring` | Least copper around a plated hole on any layer that keeps a land. Negative where the hole breaks out of its land. |
| `smallest.clearance` | Smallest gap that clearance applies to between tracks, arcs, vias and pads on one layer. Copper of one net or one connected island and allowed net ties are skipped, so different-net copper that already touches within an island is not reported here; design checks report the short. Zone copper is left out. |

## Assembly density

`front_density` (top) and `back_density` (bottom) count placed footprints
(`parts`), including placements without pads. `part_area_nm2` adds each part's
courtyard area, using its fabrication body outline only when it has no
courtyard. Closed outlines of one part are combined before measuring, ignoring
stroke width and height. Overlap **between** parts still counts toward both,
so `board_percent` (100 times the sum divided by board material area) can exceed
100%. A missing, degenerate or self-intersecting outline names the placement
and leaves that side's area and percentage unavailable, not a partial sum.
Without a usable board outline, part area can still be reported but the
percentage is unavailable.

The `test_points` on each side count marked pads and vias by **test face**, not
placement side. A point marked for both processes on a face counts once there;
a point marked on both faces counts once on each, but once in `counts.test_points`.

## Vias by span

`vias_by_span.value` groups placed vias by their physical first and last copper
layers, numbered from L1 on the front. Each row includes `first`, `last`, the
layer IDs `first_layer` and `last_layer`, `kind` (through, blind or buried) and
`count`. The span comes from the placed via, not a named type's defaults.

## Unrouted connections

`unrouted_by_class.value` lists the same accepted ratsnest edges that design
checks report as unconnected, not one entry per incomplete net. A row gives
the net class ID and name, the effective preferred routing width in
`track_width_nm`, a `count` and the `connections`. Each connection gives the
accepted net index and name, both component/terminal addresses and their
footprint/pad addresses. CSV lists the net and terminal pairs in **Objects**.
The table and CSV append the class ID in brackets to distinguish classes with
the same name. **Unclassified** without an ID means no assigned class.

Like a design check, the report calculates enabled copper pours if needed
before listing connections. A failed pour or **Remove pours** leaves only
contacts between pads, tracks, arcs and vias. Reading the report does not
turn pours back on. On a board with no tracks, arcs, vias or zones, overlapping
pads alone do not clear an airwire, even after an explicit refill.

A net in several classes appears under each, using the width resolved across
all its classes. Do not sum those classes for a board total. Conflicting
preferences leave the width unavailable but keep the connections visible.
Unclassified nets use the board width. With no opens the list is `[]` and the
table shows zero. If design checks cannot use the board geometry, or a
populated board lacks accepted connectivity, the report gives the reason
instead of an open count.

## Smallest features

Each smallest feature has its `value_nm`, the board point `at` and the `items`
that make it: track, arc or via IDs, `footprint-N:PAD` for a pad, or
`footprint-N:npth:I` and `footprint-N:np_slot:I` for the footprint's non-plated
hole or slot, counted from 1. Equal features report the first one found.
