# Technical layers: roles, front/back pairs and flipping

November 23, 2026. Design note for [#568](https://github.com/tangency-labs/pcbcraft/issues/568),
linked to footprint editing in [#79](https://github.com/tangency-labs/pcbcraft/issues/79) and
fabrication outputs in [#59](https://github.com/tangency-labs/pcbcraft/issues/59). It extends
[layer identity, purpose and physical order](pcb-representation.md#layer-identity-purpose-and-physical-order)
for non-copper layers. Copper layers and the physical stackup are out of scope. The flip
fixture below is implemented; roles, pairs and their resolution are proposed.

## Current behavior

A board layer has a stable ID, a display name, a typed purpose and an optional
`front` or `back` side. Mask, paste, silkscreen, adhesive, fabrication and
courtyard layers always have a side, outline layers never do, and mechanical and
user layers may.

Footprint artwork has one of three purposes: fabrication, silkscreen or
courtyard. Pads supply copper, mask and paste openings. Placement resolves both
against the part's side, so a part on the back is mirrored about its origin, its
artwork is drawn on the back side, its silkscreen goes to the bottom legend, and
its pads go to the bottom copper, mask and paste files. Courtyard artwork feeds
the per-side courtyard overlap check and the Gerber X3 courtyard; fabrication
artwork feeds the X3 body outline.

A board drawing, added with `pcb.add_drawing`, names one non-copper board layer
by ID. It belongs to the board, not to any part.

## Purpose and role

Purpose says which surface or process a layer serves and decides the output file.
A role says what a drawing is for, independent of the layer's name and purpose.
Roles let a board carry several drawing layers of the same purpose, such as
mechanical layers for assembly, 3D bodies and dimensions, and let a footprint say
which of them each piece of artwork belongs on.

A role is an optional field on a non-copper board layer and on footprint artwork.
Copper and outline layers take no role. Courtyard layers and courtyard artwork
take only `courtyard`. Silkscreen artwork takes no role, because the legend is
already chosen by purpose and side. A role token this release does not know is
kept as written, saved again unchanged and reported; it is never dropped or
renamed.

## Roles

Part roles describe a part and follow it to the side it is placed on. Board roles
document the board as a whole and do not follow a part.

| Role | Kind | What it holds | Sided | Consumers |
| --- | --- | --- | --- | --- |
| `assembly` | part | Part outlines and reference designators for assembly | yes | Assembly drawings (#59) |
| `courtyard` | part | Keep-clear area around a part | yes | Courtyard overlap check, Gerber X3 courtyard |
| `body_3d` | part | Outline of the part's 3D body, seen from above | yes | Gerber X3 body outline, 3D view |
| `keep_out` | part | Mechanical keep-out area, drawn for documentation | yes | Assembly and fabrication drawings; not a routing rule |
| `glue` | part | Adhesive dots placed before soldering | yes | Adhesive output (#59) |
| `fabrication_notes` | board | Notes and drawings for the fabricator | no | Fabrication drawing (#59) |
| `dimensions` | board | Dimension lines and measurements | no | Fabrication drawing (#59) |
| `assembly_notes` | board | Board or panel notes that are not part outlines | no | Assembly drawings (#59) |

The courtyard check and the Gerber X3 layers exist today; the other consumers are
planned.

## Front/back pairs

A pair is declared, never matched by name. Two layers with the same part role form
a pair when each names the other's ID in an optional `partner` field. A pair is
valid only when both layers belong to the same setup, name each other, have the
same role, and one is `front` and the other `back`. A role has at most one pair
and a layer belongs to at most one pair. A malformed pair is refused before any
change. Board roles are not paired.

Purpose-only layers keep today's resolution by purpose and side and need no pair:
mask, paste, silkscreen and the fabrication and courtyard layers used by artwork
without a role.

## Which layer holds artwork

For artwork with a part role on a part placed on side S:

1. If the role has a pair, the pair's layer on S.
2. Otherwise, the one layer with that role on S or with no side.
3. Otherwise, no layer.

Artwork with a board role resolves to the one layer with that role and no side,
whichever side the part is on; otherwise to no layer. Artwork without a role
resolves by purpose and side, as today.

## Flipping a footprint

Flipping mirrors the part about its origin, moves its pads to the other side's
copper, mask and paste, and resolves each piece of artwork again on the new side
with the rules above. A paired part role moves to the partner layer; a layer with
no side holds its artwork on both sides. The resolution is never saved: the file
records only the part's side, so flipping back restores the same bytes.

A missing counterpart never refuses the flip. Refusing would block a placement edit
because of a documentation layer, and choosing some other layer would move a
drawing nobody asked to move. Instead, artwork whose role has no layer on the new
side keeps its role and geometry and is reported with no layer in the board view
and project inspection. Outputs that consume that role refuse until the user makes
an explicit choice: add the missing layer, declare the pair, or remove the role from
the footprint. Because the resolution is not saved, adding the layer later resolves
the part without editing it. Artwork without a role whose back layer is missing,
such as fabrication artwork on a board with no back fabrication layer, moves to the
back side as it does today.

## Board-level notes and drawings

Board drawings and notes stay on their assigned layers. Flipping a part, declaring,
changing or removing a pair, or changing a layer's role never moves them or
changes their points. Removing an occupied layer, or changing its purpose, still
requires explicit reassignment or rejection.

## Fixture

`crates/engine/src/board/side_layer_tests.rs` sets up a two-layer board from the
resistor fixture with every preset technical layer except the back fabrication
layer. It adds board drawings on the front fabrication and front silkscreen
layers, then flips a resistor with silkscreen, fabrication, courtyard and paste to
the back. The flip is accepted; the artwork is mirrored onto the back side; the
paste is in the bottom paste file and the silkscreen in the bottom legend; the
board drawings and layers are unchanged; and flipping back restores the saved
bytes. When roles and pairs land, the same fixture gains role artwork: assembly
artwork moves to the back layer of its pair, artwork whose role has no back layer
reports no layer, and board-role artwork stays on its layer.

## Order of work

1. This note and the flip fixture.
2. Roles on board layers and footprint artwork, with their storage.
3. Front/back pairs.
4. Role resolution when a part changes side, extending the fixture.
