# Fabrication drill files

**Manufacture › Fabrication › Output Setup** and `pcb.export_fabrication` keep
plated pad drills and through vias in `-PTH.drl`. When drill output is
selected and the board contains circular non-plated footprint holes or
non-plated slots, `-NPTH.drl` contains just those and the fabrication archive's
manifest lists both files. A board with neither has no `-NPTH.drl` member, and an
output configuration without drill output writes neither drill file. Non-plated
openings create no copper or paste features, and no mask opening unless the
footprint's pad stack asks for one on that side (`mounting_mask` or
`opposite_mask`).

Both files measure from the selected placement origin, with Y reversed from
board coordinates, in millimeters (`METRIC`) with an explicit decimal point.
Hole and slot coordinates are written to six decimal places: exact whole
nanometres, the same resolution as the Gerber layers. A hole centre therefore
lands exactly where the Gerber features around it were drawn, whichever origin
the export uses, as XNC 2021.11 §2.6 asks of drill files that are part of
fabrication data. The machining schedules write their pilot coordinates the
same way.

Tool diameters are written to three decimal places (0.001 mm), rounded from
integer nanometres with halves going up. Holes and slots whose sizes round to the
same written diameter, such as 3.2 mm and 0.126 in (3.2004 mm), share one tool
when their tolerance and press-fit requirements agree. The non-plated tool size is the
finished diameter, with no plating allowance. A non-plated diameter that rounds
to zero stops export instead of writing a zero-size tool. This is a file
precision limit, not a fabrication rule.

Each drill file's header names its content with Gerber X2 file attributes in
XNC standard comments (`; #@! TF.…`): `FileFunction,Plated,1,N,PTH` or
`FileFunction,NonPlated,1,N,NPTH`, where N is the board's copper layer count,
plus `GenerationSoftware` and a deterministic `SameCoordinates` GUID derived
from the resolved export frame (origin, axis convention and unit), matching the
Gerber layers of that export. Readers that ignore attributes see ordinary
comments.

### Castellated holes

Bind the footprint's marked round plated holes to a straight exterior edge before export.
The package keeps full `CastellatedPad` copper flashes and mask openings, with
`CastellatedDrill` tools in the plated Gerber and XNC files. **Plate before profiling**
through those holes. Inspect the drill centres against the profile in the same frame.
A tangent, corner, lost binding, failed material intersection or press-fit hole cannot
be exported as a castellation. Include copper, mask, profile and drill together;
IPC-2581 output is not supported for these contacts.

Routes meet a bound pad on the plated copper left inside the board, with room for the track
and the edge clearance, not at the hole centre. A pad without that room is refused by name,
with the clearance; use a narrower track or a longer pad.

### Blind and buried vias

A [blind or buried via](../automation/headless-mcp.md#blind-and-buried-vias) is
drilled only between its first and last copper layer, so it is not in
`-PTH.drl`. Each pair of copper layers that such vias join gets its own plated
file, named by the layers counted from the top: `-PTH-L1-L2.drl` for vias from
the top layer to the first inner layer, for example. Its header says
`FileFunction,Plated,A,B,Blind` when the pair includes an outer layer and
`FileFunction,Plated,A,B,Buried` otherwise. Through vias and pad drills stay in
`-PTH.drl`. The copper layers flash a via's pad only on the layers it reaches,
and a solder mask opens over it only on a face it reaches. The drill chart and
the census below give these files' rows their `layers`, `[A, B]`.

### Hole tolerance and press-fit

Holes of one size with different
[tolerances or press-fit marks](../libraries/footprint-schema-v14.md#hole-tolerance-and-press-fit)
get a tool each, the ordinary holes first. The tool carries Gerber aperture
attributes as XNC tool attributes: `.DrillTolerance` with the plus and minus
tolerance in millimetres (Gerber 2026.05 §5.6.11), and `.AperFunction` for a
press-fit hole:

```
T2C1.000
; #@! TA.AperFunction,ComponentDrill,PressFit
; #@! TA.DrillTolerance,0.09,0.06
T3C1.000
; #@! TD
```

`TD` ends the attributes, so they apply to that tool only. A one-sided tolerance
has a 0. A toleranced size off the 0.001 mm tool grid keeps its finished range:
the tolerance is written from the rounded tool size, and export stops with the
reason when the tolerance is narrower than that rounding. The Manufacturing view
shows both beside the tool. Other tools have no
attributes, and a board without tolerances or press-fit has none at all. Many fabricators
work from the drawing or the order notes, so state critical tolerances there too.

### Slots

Straight plated and non-plated slots are written in their drill file as routed
slots (Ucamco XNC 2021.11 §§3.6–3.12): the tool for the slot's finished width,
then `G00` to one end, `M15`, `G01` to the other end, `M16` and `G05` to return
to drill mode. Plated slots use the width after plating, like plated holes. A slot
whose length equals its width has one cap centre and is written as an ordinary
drill hit. Export stops instead of writing a slot whose width rounds to zero or
a longer slot whose cap centres fall on the same board grid point (possible at
rotations other than quarter turns). Curved or general rout paths are not written.

Vias with a stated [via protection](../pcb/via-protection.md#fabrication-output)
stay in their plated drill file under their ordinary tool. The package lists them, with their
IPC-4761 type, in `-Via-Protection.csv` at the same positions and drill sizes,
and the Manufacturing review refuses a schedule row without a matching plated hit.

### Export check

The export record also carries a `drill_census` check that reads back the
written `-PTH.drl`, any blind and buried via files and, when present, `-NPTH.drl` files and compares their hit
and routed-slot counts per plating kind, tool number and finished diameter (at the 0.001 mm
drill unit) against the board snapshot. It reports `matched`, plated and
non-plated totals, ordered per-tool `entries`, any `mismatches`, and
`parse_errors` if a drill file could not be read. An unreadable file is kept
apart from one with missing holes: its file total and per-tool file counts are
null and its tools are not listed as mismatches, while the other drill file is
still compared. Read-back reads every tool number the export writes, including
`T100` and above when a file has more than 99 tools. It rejects coordinates
in exponent notation and tool number 0, even if the hole counts
would otherwise match. A census error is reported without changing the exported
files.

## Optional Gerber drill maps and drill drawing

Default fabrication export writes only the XNC drill files (`-PTH.drl`, any
blind/buried `-PTH-L<first>-L<last>.drl` span files, and `-NPTH.drl` when
non-plated holes or slots are present) plus any machining and via-protection
schedules. Pass `drill_maps: true` to `pcb.export_fabrication`
(or use **Manufacture › Drill map… › Export ZIP with drill map** on desktop) to
also emit Gerber X2 drill data and a stroke-drawn drill map in the same
coordinate frame and integrity manifest:

- `<stem>-PTH.gbr` (`%TF.FileFunction,Plated,1,N,PTH*%`): positive-polarity
  Gerber X2 drill data with circular flashes for plated holes and linear strokes
  for plated slots, using `%TA.AperFunction,ViaDrill*%` for vias and
  `%TA.AperFunction,ComponentDrill*%` for component pad drills and plated slots.
- `<stem>-NPTH.gbr` (`%TF.FileFunction,NonPlated,1,N,NPTH*%`): emitted when
  `-NPTH.drl` is emitted, with circular flashes for non-plated holes and linear
  strokes for non-plated slots under `%TA.AperFunction,MechanicalDrill*%`.
- `<stem>-Drillmap.gbr` (`%TF.FileFunction,Drillmap*%`): a positive-polarity
  vector drawing that places a clearance-bounded tool symbol at each hole centre
  and routed slot midpoint and renders a tabular drill legend below the board
  outline or lowest hole/slot endpoint, whichever is lower. The header starts
  2 mm below that edge plus `drill_chart_offset_mm` (default `0`). Offsets
  below −1 mm are refused to protect the symbol clearance; maximum 100 mm.

The drill-map handoff also includes per-part and grouped BOMs and a placement
CSV for Base or the selected `variant` UUID. Assembly tables and optional X3
layers use that same build and the resolved fabrication origin. Placement is in
millimetres viewed from above, including bottom rotations. Resolve pending
Update PCB changes before exporting. Ordinary bare-board exports stay separate.

The manifest's `handoff` records the logical project SHA-256, board, settings,
symbols, resolved frame and, for saved recipes, capture time and recipe identity.
ERC and saved-effective-rule DRC run on that snapshot. Counts are current at
capture, not release approval. The handoff lists findings covered by saved ERC and DRC waivers; export does not create waivers. Manufacturing
shows the tables and check summary; **Compare source with open project** checks
whether the logical documents and copper fill still match. On boards with zones,
pour before export: the plots and DRC share the frozen fill, and the handoff
records a SHA-256 of its copper as `fill_sha256`. Removing the pour or pouring
different copper invalidates the comparison even without a document edit.
Repouring identical copper keeps it valid. Unsupported DRC geometry
refuses the handoff, including drill-only selections. Review requires the plated
XNC and Gerber pair and, when recorded, both non-plated counterparts.
The handoff records the resolved member names separately from the file hashes.
Review checks that selection and the recipe's test-netlist flag, so removing a
selected plot or netlist and its hash row still leaves an incomplete package.
A drill-only selection does not require copper plots.
Retrying the same capture preserves member bytes and ZIP metadata. A new recipe
capture may change the timestamp, Gerber creation attributes and affected hashes.

Both `-PTH.gbr` and `-NPTH.gbr` match their corresponding XNC files at exact
nanometre coordinates and 0.001 mm rounded tool diameters/widths; they never
emit deprecated `.AperFunction,Slot`. Tool symbols default to `A`, `B`, … in
deterministic tool order and can be overridden per board with
`pcb.set_drill_map_symbols` (keys `pth:<diameter_nm>` / `npth:<diameter_nm>`,
values 1–3 uppercase ASCII alphanumerics starting with a letter). Use the written
XNC tool diameter in nanometres: a 1,000,400 nm via and a 1,000,000 nm plated
pad drill share `pth:1000000`, but retain distinct Gerber aperture functions.
When ordinary and castellated holes share a tool key, the first chart row takes its
override and the other gets its own default symbol; the chart method tells them apart. Exporting with
`drill_maps: true` refuses if two distinct active tool keys map to the same symbol, if two
hits share exact coordinates, if adjacent hits are too close to separate their
symbols cleanly, if a saved recipe disables drill output, or if the board has a
blind or buried via: the maps show only holes that run through the board. Default
exports without `drill_maps: true` are unaffected.
