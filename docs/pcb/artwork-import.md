# Artwork import

**Import Artwork** adds SVG or DXF line art to a board layer, or turns closed
contours into the board outline. Use it for logos, mechanical outlines from a
CAD program, or fabrication notes drawn elsewhere. The artwork becomes ordinary
board drawings, so it can be moved, edited or deleted like drawings made with
the Draw tools.

Open it from **File → Import Artwork…**, from **Home → Import Artwork…**, or
from **PCB Layout → Draw → Import → Artwork**. Agents use `pcb.import_artwork`;
see [Board commands](../automation/board-commands.md#artwork-import).

PNG and other raster images aren't imported yet. The dialog offers non-copper
layers. For printed antennas and copper logos, use `pcb.import_artwork` with
DXF and a copper layer UUID. Set `stroke_nm` for open paths and optionally
`net` to assign both tracks and pours. Preview with `dry_run: true` first:
shorts, clearance violations and clipped pours block the edit. Without `net`,
tracks take the net of the copper they touch, and each pour is an unassigned
pour: isolated copper of its own that joins no net. Unassigned pours can be
moved, split, copied to other layers and deleted like other zones, but not
merged; the zone panel and inspection show them as **Unassigned**. A copper
import returns the new `track_ids` and `zone_ids`. Closed DXF contours on a
solder-mask layer create openings rather than strokes; nested contours keep
their holes. The default chord tolerance is 1 µm for DXF on copper or solder mask (10 µm on other layers). Boards with persistent track net
assignments, unassigned pours or filled mask drawings save as board format 102;
ordinary assigned zones alone do not upgrade the board.

## Choosing and placing the artwork

Choose an `.svg` or `.dxf` file. On the desktop you can also type a path and
press **Load**. The format follows the file's extension and can be changed. The
file must be UTF-8 text of at most 4 MiB, so binary DXF must be saved as ASCII
DXF first.

| Field | What it does |
| --- | --- |
| Layer | The board layer to draw on. Board Outline is listed first, then the silkscreen layers. |
| Units | What one file unit measures. **From file** uses the SVG's absolute `width` against its `viewBox`, or CSS pixels (1/96 inch) when the size isn't absolute; for DXF it uses `$INSUNITS`, or millimetres when that is missing or unitless. |
| Scale | A factor from 0.001 to 1000 applied after the units. |
| Anchor | The point of the artwork placed at X and Y: the file's own origin (in an SVG, the top-left corner of its `viewBox`), the centre, or a corner of its bounding box. |
| X, Y | Where the anchor lands, in the board display units. |
| Fill | On silkscreen layers, **Solid** fills closed shapes; holes stay open. |
| Width | The line width of the drawings, on layers other than Board Outline. Solid fill has no width: filled shapes keep the artwork's exact edges. A DXF on a solder-mask layer has no Fill or Width: its closed contours become openings, and a note says that open paths are left out. |
| Tolerance | The largest distance between a curve and the straight pieces that replace it. |
| Mirror horizontally | Flip the artwork left to right before it is placed. |
| Replace the existing board outline | On Board Outline, remove the current outline in the same step. |
| Skip elements that can't be imported | Import the rest of the file and list what was left out. |
| Source layers | Shown when the file has Inkscape layers, top-level SVG groups or DXF layers. Clear a layer to leave it out, also when something on it keeps the file from being imported. SVG artwork outside the named groups is listed as **(ungrouped)**. |

The preview below the fields shows the drawings, their size and the units used,
without changing the board. Solid fill is previewed as filled areas with their
holes, as on the board. **Import** adds them as one undo step. Import and
Cancel stay at the bottom of the dialog while the fields scroll.

## What is read

- SVG: `path` (all commands, including arcs), `rect` (with rounded corners),
  `circle`, `ellipse`, `line`, `polyline` and `polygon`, inside `svg`, `g`, `a`
  and `switch`, with `transform`, `fill-rule` and `display: none`.
- DXF: `LINE`, `ARC`, `CIRCLE`, `ELLIPSE`, `LWPOLYLINE` and `POLYLINE` with
  bulges, `SOLID`, `TRACE`, solid `HATCH` with closed polyline boundaries,
  and `SPLINE` from its control points, knots and weights, unless it has a gap. DXF pieces
  whose ends meet are joined into one contour: within 0.0001 mm in the file, before
  scaling, on drawing and Board Outline layers, and within 1 nm on the board on copper
  and solder-mask layers, so the error each entity reports also covers its joins. DXF Y
  points up and is flipped.

Board drawings are straight segments, so curves become short straight pieces
within the chosen tolerance.

## What is refused

The import is exact or it doesn't happen; a refusal says why and where.

- Text, images, `<use>`, patterned hatches, block references, fit-point-only splines and
  other elements the import can't represent refuse the import with their
  location, such as `<text> "title" at line 12` or `TEXT at line 88, layer "0"`, unless
  **Skip elements that can't be imported** is on. Skipped elements are then
  listed in the preview and in the command's reply.
- On Board Outline every contour must be closed. A contour that crosses or
  touches itself or another contour is refused with the place where it happens.
  It must also stay clear of the outline already on the board, arcs included, on
  every outline layer. Together with the import, the outline must be one fabrication
  can use: made of closed drawings, with every footprint cutout inside board
  material. A contour holds at most 256 points. **Replace the existing board outline** removes the
  drawings on the chosen layer only.
- On a board with teardrops an outline can't be imported, because teardrops are
  shaped within it; remove them first. Copper import also requires geometry that DRC can check.
- Solid fill is offered on silkscreen layers only, and open DXF contours can't
  be filled.
- A board holds at most 512 drawings, 4096 stroked points and 16384 filled
  points. An import that would exceed them is refused with its counts; raise the
  tolerance or simplify the artwork. Artwork with
  thousands of contours nested in each other is refused too. Off Board Outline, paths longer than 256 points are stored as
  several joined drawings.

Hidden SVG elements, DXF paper-space entities, polyline widths and layers left
out by the source-layer choice are noted in the preview rather than refused.
