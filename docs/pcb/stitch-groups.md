# Stitch groups

A stitch group records which vias were placed together, so they can be removed
together later. `pcb.set_via_stitch_group` puts addressed vias into one group (a
UUID the caller chooses) or takes them out with `clear: true`;
`pcb.remove_stitch_group` deletes every via of one group in one undo step and leaves
all other copper alone. The group is saved with each via in `pcbcraft-board/77`
(boards without stitch groups keep their existing format). Copies and pastes leave
it behind, and locked vias refuse group changes. While the board stores teardrops, stitch-group commands are unavailable, as other via edits
are. `pcb.remove_stitch_group` and `pcb.fence_route` also work on arc-bearing boards without
footprint relations; `pcb.set_via_stitch_group` remains unavailable while the board stores
circular copper. There is no editor control for stitch groups yet; use the commands.

`pcb.stitch_zones` fills the overlapping retained copper of same-net zones on different
layers with stitching vias in one group. Vias are placed on a grid at the requested pitch,
only where the whole via lies inside every zone's filled copper. A site whose via would add
a design-check finding is skipped and reported, so the stitched vias keep the check clean.
Remove them all with `pcb.remove_stitch_group`. Pour copper first if pours were removed.
Both placed and skipped sites are reported row by row (increasing Y, then X); IDs on a
preview are not reserved.

`pcb.fence_route` places one or two rows of ordinary grouped shielding vias along a routed
track chain (straight segments and/or circular arcs) or an active differential pair at exact
centerline offset (`offset_nm`) and row-measured pitch (`pitch_nm`). For a differential pair,
rows are placed strictly on the outward sides of the coupled legs, never between them. Every
surviving batch is checked by the shared incremental design check (including circular copper
and zone fill when zones are present) so placed vias never join different nets or add findings.
Skipped sites are reported with their rule, `dry_run` previews without editing, and the whole
fence can be removed at once with `pcb.remove_stitch_group`.
