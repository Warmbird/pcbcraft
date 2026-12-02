# Fabrication drill files

**Manufacture › Fabrication › Output Setup** and `pcb.export_fabrication` keep
plated pad drills, plated slots and through vias in `-PTH.drl`. If the board contains circular
non-plated footprint holes, `-NPTH.drl` contains just those holes and the
fabrication archive's manifest lists both files. A board without those holes
has no `-NPTH.drl` member. Non-plated openings do not create copper, mask or
paste features.

Both files measure from the selected placement origin, with Y reversed from
board coordinates and lengths written in millimeters to three decimal places.
The non-plated tool size is the finished diameter, with no plating allowance.
A non-plated diameter that rounds to zero stops export instead of writing a
zero-size tool. This is a file precision limit, not a fabrication rule.

A plated slot is normally written as one routed path. Its tool is
the slot's finished width, and the path runs between the centres of its two
round ends after the footprint's placement, rotation and back-side mirroring.
Round hits come first in drill mode. Slots follow in rout mode, as defined by
the published XNC subset of IPC-NC-349 (Ucamco XNC Format Specification,
revision 2021.11, sections 3.6, 3.7 and 3.10 to 3.12): `G00` moves to one end,
`M15` lowers the tool, `G01` routs to the other end and `M16` raises it. A final
`G05` returns to drill mode before `M30`. For example, a 0.56 mm slot is:

```text
T2
G00X5.500Y-7.000
M15
G01X6.500Y-7.000
M16
G05
```

Each slot is one rout under its width's tool, shared with round holes of the
same diameter. If both path endpoints round to the same 0.001 mm point in the
output coordinates, the slot is written as a round hit, even if its original
width and length differ. A slot width that rounds to zero stops export. A board
without slots produces the same drill files as before.

Each drill file's header names its content with Gerber X2 file attributes in
XNC standard comments (`; #@! TF.…`): `FileFunction,Plated,1,N,PTH` or
`FileFunction,NonPlated,1,N,NPTH`, where N is the board's copper layer count,
plus `GenerationSoftware` and a deterministic `SameCoordinates` GUID derived
from the resolved export frame (origin, axis convention and unit), matching the
Gerber layers of that export. Readers that ignore attributes see ordinary
comments. Tool and hole attributes are not written yet.
