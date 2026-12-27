# Net branches

Record a width, via requirement or expected current for **part of one board net**.
For example, put J1.1, C1.1, U1.VIN and L1.1 in a +24V supply trunk. R14.1
can stay outside the branch. To describe a separate sense connection, make a
second branch from C1.1 to R14.1. Sharing C1.1 is allowed. This does not split
+24V, create a jumper or net tie, or label particular tracks or vias.

These commands record intent only. They do not select routes, enforce a width,
check current capacity, change connectivity or affect schematic synchronization,
ERC, DRC, netlists, BOM, pours or ratsnest. There is no branch form yet.

## Find the pads and preview an edit

In live or headless [MCP](../mcp.md), use `list_commands` with `filter: "branch"`
and `describe_commands` for the full input schemas. Run `net_branches.inspect`
with `include_uncovered_pads: true` through `execute`. Supply `board` to address a
particular physical board and optionally `net` to restrict the result. The
`uncovered_pads` list shows pads on persistent nets not already in a branch on
that net. Use `actual_net` and just the `footprint` and `pad` fields from the
reported pads. References and pin names help you recognize pads, but are not
addresses. Promote a derived schematic net before using it. An imported local
net's UUID comes from the board UUID and its stored local net ID, never its name.

For example, substitute your own revision, net UUID and pad addresses here:

```json
{
  "command": "net_branches.create",
  "params": {
    "expected_revision": 12,
    "dry_run": true,
    "name": "+24V trunk",
    "net": "8e21fc5d-2919-42c6-90cb-674041254b44",
    "pads": [
      {"footprint": "footprint-17", "pad": "1"},
      {"footprint": "footprint-21", "pad": "VIN"}
    ],
    "preferred_width_nm": 800000,
    "min_via_count": 2,
    "current_a": "2.5",
    "origin": "user"
  }
}
```

Check the returned `net_branch`, then repeat without `dry_run` to commit. The
preview UUID is provisional. Keep the committed `id`; `branch_revision` starts
at 1. The outer `revision` is the project revision to use for the next edit.

## Fields and limits

A board holds at most 512 branches. Give each branch a trimmed, control-free
name of 1–200 characters and 2–256 distinct pads. Several lands of the same pin
and assigned board-only pads are valid. Order is canonicalized by placement ID
and pad number. Supply at least one sizing field or `current_a`; omit unset
fields rather than writing `null`.

- Integer nanometres: `min_width_nm`, `preferred_width_nm`, `max_width_nm`,
  `min_via_diameter_nm`, `preferred_via_diameter_nm`, `min_via_drill_nm` and
  `preferred_via_drill_nm`. Stay within the board and net-class hard limits.
  A preference must fit the minimum and maximum. Drills must be smaller than
  the corresponding diameters, with room on both sides for the annular ring.
- `min_via_count`: integer from 1 through 64.
- `current_a` (amperes) and `temp_rise_k` (kelvin): positive canonical decimal
  strings, at most 36 digits and 18 decimal places, no exponent, leading zeros
  or trailing fractional zeros. Omit the rise if unknown; none is inferred.
- `note`: at most 500 characters. `origin`: `user`, `agent` or `import`, for
  provenance only. A note or rise alone is not a sizing requirement.

## Confirm, replace or remove

`net_branches.inspect` is read-only. Its `net_branches` rows include `net_name`,
`health`, `review_reasons` and the live `reference`, `pin_name` and `actual_net`
for each address (null if unavailable). Moving, rotating, flipping or renaming
a footprint does not change its ID. Update PCB does not repair or delete a
branch. Look for `needs_review` and check **all** reasons: `NetInactive`,
`NetSplit` (even if the UUID survived), `PadMissing`, `PadUnassigned` or
`PadNetChanged`. Pad reasons identify the affected pad and its current net.
In a live editor session, the complete `net_branches.inspect` reply frame must
fit the 16 MiB live reply limit; larger reports return `cap_exceeded` rather
than truncating or dropping review reasons. Narrow the query with `net`, omit
`include_uncovered_pads`, or run `net_branches.inspect` in a headless session
for a single oversized net.

`net_branches.update` takes `id` and the complete replacement fields, not a
patch. Recheck the net and submit the intended pads again to confirm the
current split history. The branch keeps its UUID and advances its revision.
`net_branches.remove` takes `id`. Each edit requires `expected_revision` and
supports optional `board` and `dry_run`. A committed edit is one Undo step.

For multiple nets use `net_branches.apply`, with the same envelope and an
`operations` array of 1–256 objects in order. Each has `op` (`create`, `update`
or `remove`) plus that command's fields, without the envelope. The reply lists
`operations` with zero-based `index`, `op`, `id`, branch `revision` and the
canonical `net_branch` (the former record for removal). A refusal such as
`details.reason: "pad_wrong_net"` identifies the failing operation in
`details.index`. A stale revision, refusal or dry run publishes nothing; a
successful change is one project revision and one Undo step. All five commands
also work as [headless batch steps](../automation/headless-mcp.md#ordered-batches).

See [native storage and compatibility](../formats/native-project-storage.md#net-branches).
