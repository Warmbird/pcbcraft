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
board coordinates and lengths written in millimeters to three decimal places.
The non-plated tool size is the finished diameter, with no plating allowance.
A non-plated diameter that rounds to zero stops export instead of writing a
zero-size tool. This is a file precision limit, not a fabrication rule.

Each drill file's header names its content with Gerber X2 file attributes in
XNC standard comments (`; #@! TF.…`): `FileFunction,Plated,1,N,PTH` or
`FileFunction,NonPlated,1,N,NPTH`, where N is the board's copper layer count,
plus `GenerationSoftware` and a deterministic `SameCoordinates` GUID derived
from the resolved export frame (origin, axis convention and unit), matching the
Gerber layers of that export. Readers that ignore attributes see ordinary
comments. Tool and hole attributes are not written yet.

Straight plated and non-plated slots are written in their drill file as routed
slots (Ucamco XNC 2021.11 §§3.6–3.12): the tool for the slot's finished width,
then `G00` to one end, `M15`, `G01` to the other end, `M16` and `G05` to return
to drill mode. Plated slots use the width after plating, like plated holes. A slot
whose length equals its width has one cap centre and is written as an ordinary
drill hit. Export stops instead of writing a slot whose width rounds to zero, a
longer slot whose cap centres fall on the same board grid point (possible at
rotations other than quarter turns), or one whose distinct cap centres round to
the same 0.001 mm output point. Curved or general rout paths are not written.

Vias with a stated [via protection](../pcb/via-protection.md#fabrication-output)
stay in `-PTH.drl` under their ordinary tool. The package lists them, with their
IPC-4761 type, in `-Via-Protection.csv` at the same positions and drill sizes,
and the Manufacturing review refuses a schedule row without a matching plated hit.

With `drill_maps: true`, `pcb.export_fabrication` adds Gerber X2 drill data:
`-PTH.gbr` and, if there are non-plated holes or slots, `-NPTH.gbr`. Round
holes are circular flashes with `ViaDrill`, `ComponentDrill` and
`MechanicalDrill` aperture functions, and straight routed slots are linear
draws with the `Slot` aperture function, using the same resolved frame,
0.001 mm coordinates and finished diameters as the XNC files. The optional
Gerber data does not replace or change the XNC files.

In the same frame, `-Drillmap.gbr` is a documentation drawing tagged X2
`Drillmap`. It contains compact letters centered on the holes (and slot
midpoints) and one legend below the board outline, not drill or rout
instructions. Symbols shrink in tight areas so their ink does not overlap.
Overlay the drawing on the outline and drill layers; if Manufacturing asks you
to zoom in, no partial drawing is shown. `drill_chart_offset_mm` moves only the
legend (positive moves down, from −100 to 100 mm), never the symbols or the
drill data.

In PCB Layout, open **Manufacture → Drill map…**. **Apply drill map symbols**
saves the overrides; set the legend offset and choose **Export ZIP with drill
map** in the desktop editor. **Output Setup** generates the configured ZIP. The
browser editor can edit the symbols but uses the standard ZIP export.

Separate hits that round to the same XNC position cannot have separate symbols
there. If this happens, or if the optional files would exceed Manufacturing's
read limits, the optional export refuses with an explanation. Export without
the map to keep the standard fabrication files.

The export returns `drill_map_chart.rows` and the same columns in
`drill_map_chart.csv`. The chart is generated each time from the tools used by
that export. The current XNC writer emits through-hole files; the chart reports
that span and leaves tolerance and method blank rather than guessing them.

`pcb.set_drill_map_symbols` replaces the board's override map in one undoable
edit. For example, `symbols: {"npth:3200000":"H2"}` labels that 3.2 mm non-plated
tool `H2`. The keys use the positive authored diameter in nanometers (up to
`9223372036854775807`, without leading zeroes). Symbols are one to three
uppercase ASCII letters or digits and start with a letter. Use an
empty object to restore defaults. If two present tools in the same span are
assigned the same symbol, map export names the two tools and returns no files.
An export without drill maps does not use these overrides. When using an output
configuration with `drill_maps: true`, select drill output; the map also
requires a closed board outline for its legend, even when the profile file is
not selected.

The export record also carries a `drill_census` check that reads back the
written `-PTH.drl` and, when present, `-NPTH.drl` files and compares their hit
and routed-slot counts per plating kind and finished diameter (at the 0.001 mm
drill unit) against the board snapshot. It reports `matched`, plated and
non-plated totals, ordered per-diameter `entries`, any `mismatches`, and
`parse_errors` if a drill file could not be read. Read-back rejects coordinates
in exponent notation and tool numbers outside 1–99, even if the hole counts
would otherwise match. A census error is reported without changing the exported
files.
