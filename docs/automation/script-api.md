# Typed command interface and JavaScript script API

[`docs/schemas/pcbcraft_commands.d.ts`](../schemas/pcbcraft_commands.d.ts) is
the canonical typed command interface generated directly from
[`docs/schemas/command-contracts.json`](../schemas/command-contracts.json). It
covers both `commands` (project commands) and `window_commands` (live-editor
commands with `scope: "window"`) and serves as the script API contract for
PCBcraft's JavaScript script mode.

> **Current scope:** This slice delivers the deterministic generator, the
> committed `.d.ts` declaration file, and the CI drift and syntax check. It
> adds zero catalog commands and makes no engine runtime behavior changes. The
> embedded JavaScript runtime (selected in a later slice) registers these exact
> namespace and command names.

## Calling conventions

- **Exact dotted command names:** Every command in
  [`command-contracts.json`](../schemas/command-contracts.json) has the form
  `<namespace>.<command>` and is exposed under that exact global namespace
  binding (for example `pcb.add_via({ ... })`, `schematic.draw_wire({ ... })`,
  `edit.undo()`, `project.new()`, and `ui.drag({ ... })`).
- **Project vs window namespaces:** Namespaces whose commands come from
  `commands` (`annotate`, `edit`, `electrical_intent`, `library`,
  `net_classes`, `nets`, `parameter`, `part`, `part_groups`, `part_instances`,
  `pcb`, `project`, `schematic`, `sheet`, `template`) work in headless and live
  sessions. Namespaces whose commands come from `window_commands` (`app`,
  `arrangement`, `file`, `ui`, `view`, `window`) have `scope: "window"` and
  require a live editor (see [MCP command API](command-api.md#error-codes)).
- **Single typed options object:** Every command with parameters takes ONE
  typed options object matching JSON object semantics (for example
  `pcb.add_via({ at: { x_nm: 1000000, y_nm: 2000000 }, expected_revision: rev })`).
  - Commands with closed empty parameter schemas take zero arguments (for
    example `edit.undo()`).
  - Commands whose properties are all optional mark the options parameter
    optional (`options?: AnnotatePreviewParams`), so both `annotate.preview()`
    and `annotate.preview({ sheet })` are valid.
  - Commands with top-level `oneOf` or `anyOf` parameter schemas emit a
    discriminated union type alias (for example `AppLibraryPinRemapParams`) as
    the single `options` parameter type.
- **No keyword renaming:** Because options are passed as a JavaScript object
  literal, property names such as `class`, `from`, and `def` appear verbatim
  with no escaping or wire-name remapping (for example
  `net_classes.remove({ class: classId, expected_revision: rev })`). Property
  names that are not valid JavaScript identifiers (such as
  `"package.pad.not_in_footprint"`) are double-quoted in generated interfaces.
  In namespace interfaces, the `project.new` method is quoted as `"new"(...)`
  so TypeScript parses it as a method named `new` rather than a construct
  signature, matching the runtime call `project.new(...)`.
- **Optional vs nullable:**
  - An optional field uses `?:` (for example `board?: string;` or
    `auto_heal?: boolean;`) and may be omitted from the options object. When a
    schema declares a `default`, the generator emits a JSDoc `@default` tag on
    the field (for example `/** @default true */` or `/** @default "left" */`).
  - `| null` appears **only** when the JSON Schema explicitly accepts `null`
    (for example `type: ["string", "null"]`, an `enum` containing `null`, or a
    `oneOf`/`anyOf` branch with `type: "null"`). Passing `null` for a
    non-nullable optional field is invalid.
- **Return value:** Every command returns `CommandResult`
  (`interface CommandResult { [key: string]: unknown; }`), or a dedicated
  `<Command>Result` interface if a contract declares a `result` schema,
  matching the JSON object results documented in
  [MCP command API](command-api.md) and [Headless MCP](headless-mcp.md).
- **API version constant:** `COMMAND_API_VERSION` mirrors `command_api_version`
  from [`command-contracts.json`](../schemas/command-contracts.json) as a
  literal constant (`declare const COMMAND_API_VERSION: 1;`).

## JSON Schema to `.d.ts` type mapping

| JSON Schema construct | Generated `.d.ts` type | JavaScript value |
| --- | --- | --- |
| `type: "string"` | `string` | `string` |
| `type: "integer"` / `type: "number"` | `number` | `number` |
| `type: "boolean"` | `boolean` | `boolean` |
| `type: "null"` | `null` | `null` |
| `{}` (untyped schema) | `unknown` | any JSON-compatible value |
| `false` / empty `enum: []` / empty `type: []` | `never` | unsatisfiable |
| `type: ["T", "null"]` | `T \| null` | `T` or `null` |
| `const: v` | exact literal (`"net"`, `1`, `1.5`, `false`, `null`) | exact constant |
| `enum: [...]` | sorted literal union (plus `\| null` if `null` is allowed) | one of the enum values |
| `type: "array"` + `items` | `T[]` (or `(A \| B)[]` when `items` is a union) | `Array` of `T` |
| `type: "array"` + closed `prefixItems` | `[T1, T2, ...]` (`[]` when empty) | fixed-length `Array` |
| `type: "object"` + `properties` | named `interface` (`?:` for optional fields, quoted keys when not valid JS identifiers) | plain object |
| `type: "object"` + `additionalProperties: schema` | `Record<string, T>` (or index signature `[key: string]: ...;` when combined with `properties`) | plain object |
| `type: "object"` (unstructured) | `Record<string, unknown>` | plain object |
| `oneOf` / `anyOf` | sorted union `A \| B` (merged `interface` variants when refining an outer object) | value matching a branch |
| Top-level `params` with `oneOf` / `anyOf` | discriminated union `type` alias (for example `AppLibraryPinRemapParams`) | options object matching a branch |
| `allOf` + `if` / `then` on an object | merges unconditional properties/required keys and includes conditional properties as optional (`?:`) | plain object |
| Local `$ref` (`#/$defs/...`, `#/definitions/...`) | resolved target type (with cycle guard for recursive schemas) | target value |

## Using the interface

### For AI agents

Read [`docs/schemas/pcbcraft_commands.d.ts`](../schemas/pcbcraft_commands.d.ts)
instead of parsing raw JSON Schema when authoring command calls or JavaScript
scripts. The namespace interfaces (`PcbNamespace`, `SchematicNamespace`,
`UiNamespace`, and so on) list every command signature in sorted order, and the
`interface` and `type` definitions above them give the exact required and
optional keys for every command options object and nested payload.

Example JavaScript script calling the generated API:

```js
const preview = annotate.preview({ expected_revision: rev });
const wire = schematic.draw_wire({
    bends: [],
    expected_revision: rev,
    from: { symbol: "symbol-1", terminal: "1" },
    to: { symbol: "symbol-2", terminal: "1" },
});
const via = pcb.add_via({
    at: { x_nm: 1000000, y_nm: 2000000 },
    board: boardId,
    expected_revision: wire.revision,
});
```

### For script authors and editors

`docs/schemas/pcbcraft_commands.d.ts` is an ambient TypeScript declaration file
(no top-level `import` or `export` statements), so referencing it makes all
command namespaces and option/result interfaces available globally in editors
and type checkers:

```js
/// <reference path="../schemas/pcbcraft_commands.d.ts" />
```

When type-checking scripts with a `tsconfig.json`, configure non-DOM library
types (such as `"lib": ["ES2022"]`) so the `window` command namespace does not
collide with browser DOM `window` globals.

## Regenerating and CI drift check

[`scripts/generate_command_interface.py`](../../scripts/generate_command_interface.py)
is deterministic (sorted namespaces, commands, interfaces, type aliases,
fields, literals, and unions) and uses only the Python standard library.

After changing [`docs/schemas/command-contracts.json`](../schemas/command-contracts.json),
regenerate the committed declaration file:

```sh
python3 scripts/generate_command_interface.py --write
```

Verify there is no drift without modifying files (exits `1` with a unified diff
if out of date):

```sh
python3 scripts/generate_command_interface.py --check
```

Run the fast drift, `.d.ts` syntax validation, and schema-mapping test suite
locally:

```sh
python3 -B -m unittest discover -s scripts -p 'test_command_interface.py'
```

CI executes [`scripts/test_command_interface.py`](../../scripts/test_command_interface.py)
automatically in the `library-schemas` and `windows-tests` jobs via
`python -B -m unittest discover -s scripts -p 'test_*.py'`. The drift test
regenerates the `.d.ts` declaration into an in-memory buffer, validates its
TypeScript syntax and symbol resolution using only Python's standard library,
and fails with a unified diff whenever `docs/schemas/command-contracts.json`
changes without regenerating `docs/schemas/pcbcraft_commands.d.ts`.
