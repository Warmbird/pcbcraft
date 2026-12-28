# Net branches

Record a width, via requirement or expected current for **part of one board net**.
For example, put J1.1, C1.1, U1.VIN and L1.1 in a +24V supply trunk. R14.1
can stay outside the branch. To describe a separate sense connection, make a
second branch from C1.1 to R14.1. Sharing C1.1 is allowed. This does not split
+24V, create a jumper or net tie, or label particular tracks or vias.

These commands record and resolve sizing intent from a board snapshot without
changing electrical connectivity or storing branch IDs on tracks or vias.
Branches never override net-scoped clearances and do not change ERC, DRC,
netlists, BOM, pours or ratsnest. There is no branch UI yet.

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
for each address (null if unavailable). Pass `resolve: true` to include each
branch's snapshot `resolution` (per-layer effective widths, IPC-2221A
derivations, via bounds, conservative parallel via count, provenance, conflicts
and warnings). Moving, rotating, flipping or renaming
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
canonical `net_branch` (the former record for removal). When `dry_run: true`,
each non-removed operation preview also includes `resolution` evaluated against
the candidate snapshot. A refusal such as
`details.reason: "pad_wrong_net"` identifies the failing operation in
`details.index`. A stale revision, refusal or dry run publishes nothing; a
successful change is one project revision and one Undo step. All five commands
also work as [headless batch steps](../automation/headless-mcp.md#ordered-batches).

## Resolving branch widths and via requirements

Branch sizing resolves purely from a board snapshot along one specificity
ladder: `Project < Board < NetClass < Net < Branch`.

- **Hard limits only tighten.** Effective minimums take the greatest applicable
  floor across fabrication bounds, board rules, net classes, design rules,
  branch minimums and IPC-2221A derived minimums; effective maximums take the
  least applicable ceiling. Infeasible intervals (`min > max`), annular-ring
  violations and incompatible preferences are reported explicitly in
  `conflicts`. Infeasible branches remain visible in `candidates` with their
  conflicts but are never selected automatically. Boards without a configured
  copper stackup report layer-independent bounds in `default_width` (omitted
  when copper layers exist). For equal bounds, specificity and then priority
  choose the source. The lowest UUID represents any remaining tie, and
  `rules.inspect` lists the tied contributors.
- **Preferences.** A legal branch preference overrides inherited preferences.
  When a branch sets `current_a` or `min_width_nm` without `preferred_width_nm`,
  the resolver chooses `max(inherited_preferred, effective_layer_minimum)`,
  subject to the effective ceiling. Disagreeing or incompatible preferences
  retain their source levels, IDs, revisions and values in `preference_conflicts`.
  `rules.inspect` lists the related inputs, including the limits that rejected
  a preference. A valid hard limit stays in force.
- **Clearances remain net-scoped.** Branches never override clearances,
  including voltage, insulation, class pairs, local areas or keepouts.
- **IPC-2221A derivation.** When `current_a` is set, minimum width per copper
  layer inverts IPC-2221A Figure 6-4 (`I = k * temp_rise_k^0.44 * area_mil2^0.725`,
  `k = 0.048` outer, `k = 0.024` inner) using finished copper thickness first,
  else stated base foil thickness (`base_copper.thickness_nm`), rounded up to
  integer nanometres without rounding below the requirement. When `temp_rise_k`
  is omitted on the branch, the resolver falls back only to authored net or
  agreeing net-class `allowed_temperature_rise` (skipping a net rise awaiting
  post-split review). Missing or conflicting `temp_rise_k` or unknown copper
  thickness reports `incomplete_intent` instead of assuming 10 K or unknown
  copper. A net or class current target independently sets a width floor,
  even for a branch with less current or no current of its own. Each layer's
  `inherited_derivation` reports that calculation or its unresolved status;
  `derivation` describes only the branch's own current. Conservative parallel via count uses
  `ceil(current_a / pessimistic_barrel_capacity_a)` at 20 um barrel plating
  wall and takes the greater of that derived count and explicit `min_via_count`.
- **Stale exclusions and fast path.** Membership and split history are
  rechecked before applying any branch; `needs_review` branches are excluded
  from automatic choices with warnings and reasons. Querying a saved pad
  address or a point on that pad still reports those reasons if it moved nets
  or lost its assignment. Boards without branches take the existing fast path
  (`fast_path: true`).
- **Contact-aware queries (`pcb.route_rules`).** Query by `at` (point),
  `pad` (`{footprint, pad}`), `copper` (track, arc or via UUID), or `branch`
  (branch UUID), with optional `layer`. At a shared pad, active candidates
  order by descending effective preferred width, descending minimum width,
  ascending name, then ascending UUID. When a point hits separate components
  on the same net, `ambiguous_contact` asks for a layer or copper UUID rather
  than combining the hits. Contact follows a plated barrel even on layers
  without a land. A verified direct net tie keeps the two nets separate, but
  routing copper across both pads still reports a conflict.
  For `copper`, after snapshot indexing, work stays
  local to the contacted net and component: unfinished compatible branches
  (members both on and off the component, with a track at least the candidate
  minimum width, or a via) outrank completed compatible branches; a track below
  every candidate minimum stays at Net Default while keeping offered candidates
  for deliberate promotion. In a live editor session, the complete
  `pcb.route_rules` reply frame obeys the 16 MiB live reply limit and returns
  `cap_exceeded` with guidance to narrow by `layer` or `branch` or run
  headless rather than failing at the transport limit.

See [native storage and compatibility](../formats/native-project-storage.md#net-branches).
