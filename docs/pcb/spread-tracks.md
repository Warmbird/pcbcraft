# Spread tracks to target spacing

After routing, parallel tracks often stay at their minimum clearance even where
the board has room. `pcb.spread_tracks` moves existing tracks apart to the
edge-to-edge gap you ask for. It has no menu item yet; agents use it through the
[command's parameters](../automation/headless-mcp.md).

## What moves

Two straight tracks of different nets on one layer have a gap when they run in
the same direction, at a multiple of 45 degrees, beside each other. A gap below
the target opens to the full target, or stays exactly as it is:

- Both tracks move half of the missing distance. If that is blocked, one of them
  moves all of it.
- A track in the way is pushed along if it may move too. No gap that was below
  the target gets smaller, and no other gap drops below the target.
- A track with a plain corner to another track of its net keeps that corner: the
  other track gets longer or shorter on its own line. The report lists it as
  `reshaped`.

Moved and reshaped tracks keep every clearance to copper and holes under the net
class rules, the net's distance to the board edge, and rule areas that forbid
tracks. The same holds for the area they pass over, so a large target can't move
a track across a via, a pad or other copper that stays. They keep every contact
and make no new one. Zones near a change must still join the same pads and vias. The design check must not introduce any new
finding (or leave an unverified truncated page); otherwise the changes it names are taken back.

## What stays

These tracks never move. The report lists them under `skipped`:

| Reason | Tracks |
| --- | --- |
| `locked` | Locked tracks |
| `differential_pair` | Tracks of a net in a differential pair |
| `length_matched` | Tracks of a net in a matching group, also as part of a signal path |
| `conflicting_nets` | Tracks whose copper joins more than one net |
| `unsupported_angle` | Tracks that do not run at a multiple of 45 degrees |
| `target_below_clearance` | Tracks whose net needs a clearance larger than `gap_nm` |
| `component_connection` | Tracks that touch a pad |
| `via_connection` | Tracks that touch a via |
| `branch_connection` | Tracks joined by an arc or by another track other than at a plain corner |
| `held_corner` | Tracks whose neighbour at a corner is locked, runs at another angle or continues in the same line |

Arcs do not move, and gaps to them are not listed.

## Review, then apply

1. Preview with `dry_run: true`, `gap_nm` and `expected_revision`, for the whole
   board, for listed `tracks`, or for one `target` net. Only the tracks you
   address may move.
2. Review the reply. `gaps` lists each gap below the target with its old and
   proposed size, and the `limit` that keeps it. `changes` lists every moved or
   reshaped track with its old and new ends, `retained` the addressed tracks that
   do not change, and `spread` the tracks you can select.
3. Apply the same request with `selection` set to the tracks to move and
   `expected_revision` set to the preview's revision. Add `selection` to a
   preview to see a smaller selection first.

Tracks left out of `selection` stay in place, and the selected ones move exactly
as previewed. The remaining changes are checked together again. If they are not
safe, or a track left out would have to change at a shared corner, the whole
edit is refused. A stale revision is refused too. A refusal leaves the board and
its history unchanged.

The edit is one Undo step, and repeating it changes nothing. The command runs to
its end without a cancel step; to abandon a preview, don't apply it.
