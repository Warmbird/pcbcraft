# Design rules

A design rule sets one dimension for the objects its scope selects. Rules
belong to the project and are saved in `project.json` beside the
[net classes](../formats/net-classes.md), so class rules can be written before a board
exists. A `boards` scope term limits a rule to chosen boards. Rules do not
change the [board defaults](board-rules.md) or the classes.

Copy and Cut leave design rules in the source project. Schematic fragments,
board circuits and reusable blocks do not carry them. A project created from
a template keeps its rules, with board selectors pointing to the copied boards.

This page describes the rule record, its commands and its storage. Choosing a
winner among rules that match the same object, explaining that choice, and
reporting rule ids on check results are separate work. Until that
work lands, routing and checks do not read these rules.

## Find the owner of a rule kind

Run `rules.kinds` with `{}` in an open project, including a schematic without
boards. This read-only command returns `revision`, `format` (`pcbcraft-rule-kinds/1`),
`evaluation` (`not_evaluated`) and a stable list `kinds`. Look up the `kind`
key, not its position. Each entry names one `owner` (the record family for
this kind), its `targets`, `unit` (null for references and sets) and the
`authoring_command` to use. A null command reserves vocabulary only: the kind
cannot be authored through the catalogue or passed to `rules.create`.

- `design_rule` lists the dimensions below with inclusive `minimum` and
  `maximum` input bounds and a `role` of minimum, maximum or preference.
  It describes scoped rules, not the source of a resolved value. Existing net
  classes and board defaults still have their own commands.
- `electrical_intent` includes working voltage on a net or net class.
  Impedance, length and delay targets are reserved.
- `matching_group` points to [board matching groups](../formats/matching-groups.md)
  for length tolerance and intra-pair skew. These limits are not pair-class defaults.
- `pair_class` reserves pair targets. `routing_policy` owns allowed layers and via types
  and reserves reference-net requirements. A logical reference requirement is
  distinct from [board reference planes](reference-planes.md).

Discovery does not inspect assignments, resolve conflicts or verify physical
support. Neither a width nor a layer name establishes impedance, delay or
reference coverage. Use the owner's inspection command for actual records.

## Allowed routing layers

With a board stack configured, call `rules.set_layers` from the shared engine
or MCP with `expected_revision`, `project` and `board` UUIDs, `kind` (`net`,
`net_class` or `region`), `owner` (a persistent net, class or board rule-area
UUID) and `layers` (distinct copper layer UUIDs from that board). A call replaces
one owner's set in one undo step. Send `[]` to remove it. Region identity comes
from `pcb.set_rules`; its clearance layer filter does not specify routing intent.

`rules.inspect_layers` takes `project` and `board` to list saved `sources`. Add
`net` to include that net and its assigned classes, and/or `regions` to supply
applicable area UUIDs. The query does not infer geometry. For example, a net
allowing front and back copper and a class allowing only front resolve to front;
adding a back-only region returns `conflict: true` and `allowed_layers: []`.
Without a selection the command lists records, not a resolved set.

Check `requires_review` on individual sources. An inactive net, changed logical
endpoints, inherited classification from another net, missing owner or missing
layer is not silently retargeted. If an applicable source needs review, the
result has `allowed_layers: null`. If other current sources already contradict
each other, `conflict` remains true. A net policy on an unnamed network prevents
its silent absorption into a named net: the merged net receives a fresh ID and
the old policy stays on its original owner for review. Reapply the intended
assignment or clear the old policy. These are authoring targets (`not_evaluated`),
not router or DRC enforcement or proof of electrical performance.

## Allowed via types

Use `rules.set_vias` from the shared engine or MCP with the same project,
revision and owner fields as `rules.set_layers`. Supply `vias` instead
of `layers`, for example `["through", "blind"]`. The four intent categories
are `through`, `blind`, `buried` and `microvia` (a separate process category,
not implicitly included in blind or buried). `[]` clears just the via policy.
Omit `board` to set a project-wide net or net class target, even before the
first board exists. Creating the board preserves those sources. Supply `board`
to edit a separate board-specific target. Region owners always need a board.

`rules.inspect_vias` without `board` lists project sources only. Select a
board to include its sources too; `regions` requires this selection. Each
source reports its board UUID or `null` for project intent. The
`allowed_vias` intersection starts with all four categories and narrows with
each applicable source. A through-only class and a buried-only region conflict.
No selection or an applicable source requiring review gives `null`, not a
promise that any type works. Reauthoring a layer set does not confirm a stale
via set, or vice versa. In **Effective net rules**, select a persistent net to
inspect saved targets before regions and see conditional region sources.
Use `regions` in the command for a specific intersection. `not_evaluated`
means no span, stack, fabrication capability or electrical analysis was checked;
these targets neither enable new via geometry nor enforce routing.

## The rule record

| Field | Meaning |
| --- | --- |
| `id` | Stable UUID. It never changes when the rule or the objects it names are edited. |
| `revision` | 1 when created; increased by each update that changes a field. |
| `name` | Display name, 1–200 characters. Names need not be unique; the UUID identifies the rule. |
| `kind` | The dimension the rule sets, from the net-class property list: `clearance_nm`, `min_track_width_nm`, `edge_clearance_nm`, `min_annular_ring_nm`, `min_via_diameter_nm`, `max_via_diameter_nm`, `min_via_drill_nm`, `max_via_drill_nm`, `preferred_track_width_nm`, `preferred_via_diameter_nm` or `preferred_via_drill_nm`. |
| `scope` | The objects the rule applies to (below). |
| `value_nm` | The value in integer nanometres, within the range command discovery lists for the kind. |
| `priority` | A non-negative integer. Among rules of equal specificity a larger priority wins; priority never beats a more specific scope. |
| `enabled` | `{"live": bool, "full": bool}`: whether the rule is checked while editing, and in a full design check. The two are independent. |

### Scope

A scope is the AND of its present terms. Each set term is an OR of its ids.

| Term | Selects | Specificity |
| --- | --- | --- |
| (none: `{}`) | Every object in the project | project |
| `boards` | Objects on any listed board | board |
| `net_classes` | Objects whose net belongs to any listed class | class |

A `boards` list holds 1–256 board UUIDs of the project, and a `net_classes`
list 1–256 existing class UUIDs, each once. Commands sort them; saved files
keep them in ascending order. A scope with both terms selects objects on the
listed boards whose net is in a listed class. Later terms (layers and layer
groups, nets and other objects, part groups, regions) are added as further
optional fields, so a saved rule keeps its meaning when they arrive.

## Commands

The commands take no `board`; a board is named only in a scope. Each edit
takes `expected_revision` and is one undo step. A refused edit changes nothing.

- `rules.create` takes `definition`: an object with `name`, `kind`, `scope`,
  `value_nm`, `priority` and `enabled`, all required. The rule gets a fresh
  UUID and revision 1.
- `rules.update` takes the `rule` UUID and a complete replacement
  `definition`. An update that changes nothing adds no history.
- `rules.remove` takes the `rule` UUID.
- `rules.inspect` takes no parameters and returns `revision` and `rules`, in
  ascending UUID order. Read-only sessions can run it. Project inspection also
  lists the project's `design_rules`.

```json
{"command":"rules.create","params":{"expected_revision":4,
 "definition":{"name":"Power clearance","kind":"clearance_nm",
  "scope":{"net_classes":["<class UUID>"]},"value_nm":400000,"priority":0,
  "enabled":{"live":true,"full":true}}}}
```

To turn off live checking only, update the rule with `"enabled":{"live":false,"full":true}`.

### Removing a class that a rule names

`net_classes.remove` refuses a class that any rule scope names, even with
`rebind`, and lists the ids of those rules. Change or remove the rules first.
A rebind never rewrites a rule's scope.

## Storage

Rules are an optional `design_rules` record in `project.json` after the net
classes. They use `pcbcraft-project/68` or the format already required by other
features, such as `/69` for assembly variants. They add no format number.
Earlier project headers refuse the record, and builds that do
not know it refuse it as an unknown field:

```json
  "design_rules": {"format":"pcbcraft-design-rules/1","rules":[
    {"id":"…","revision":1,"name":"Power clearance","kind":"clearance_nm","scope":{"net_classes":["…"]},"value_nm":400000,"priority":0,"enabled":{"live":true,"full":true}}
  ]},
```

Each rule is on its own line, in ascending UUID order. A project without rules
omits the record, so its bytes are unchanged. Board documents do not change. See
[project storage](../formats/native-project-storage.md#design-rule-records).
