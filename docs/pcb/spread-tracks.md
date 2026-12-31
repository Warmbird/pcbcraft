# Spread tracks to target spacing

After routing, parallel tracks often remain at their minimum clearance even
where board space is available. `pcb.spread_tracks` shifts existing parallel
straight tracks sideways toward a requested edge-to-edge `gap_nm` where room is
available, reusing the routing and clearance checks. It has no menu item yet;
agents use it through the [command's parameters](../automation/headless-mcp.md).

## What spreads

Parallel straight tracks at multiples of 45 degrees on the same copper layer
are ordered across their shared normal and shifted sideways toward `gap_nm`
when:

- the shifted copper keeps every clearance to other copper and holes under the
  net-class pair rules;
- it keeps the net's edge clearance to the board edge;
- it stays out of footprint rule areas that forbid tracks;
- it touches no copper of its own net that it did not touch before;
- when shifted copper reaches a zone, zone connectivity stays unchanged.

Where room is limited, a track backs off to the largest clear shift or stays
unchanged, and the gap report records the limiting constraint.

## What is left alone

| Reason | Tracks |
| --- | --- |
| `locked` | Locked tracks |
| `differential_pair` | Tracks of a net in a differential pair |
| `length_matched` | Tracks of a net in a matching group, also as part of a signal path |
| `conflicting_nets` | Tracks whose copper joins more than one net |
| `unsupported_angle` | Tracks not running at a multiple of 45 degrees |
| `component_connection` | Tracks pinned to a pad, via, arc, branch, or locked neighbour |
| `spacing_below_clearance` | Tracks whose net requires a clearance larger than `gap_nm` |

## Review, then apply

1. Preview with `dry_run: true`, `gap_nm`, and `expected_revision` for the
   whole board, listed `tracks`, or one `target` net. The reply returns
   `revision` and `spread_tracks` with `tracks`, `gaps` (old, proposed, and
   target gaps plus any `limit`), selectable `spread` track IDs, and `skipped`
   exclusions.
2. Apply with `tracks` set to the reviewed selection (allowing individual
   exclusions), `gap_nm`, and `expected_revision` set to the preview's
   revision.

A stale revision or any listed track that can no longer spread refuses the
whole edit and leaves the board and history unchanged. Otherwise the reviewed
selection commits as one Undo step, and running it again changes nothing.