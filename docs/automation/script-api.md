# Typed command interface and Starlark script API

[`docs/schemas/pcbcraft_commands.pyi`](../schemas/pcbcraft_commands.pyi) is the
canonical typed command interface generated directly from
[`docs/schemas/command-contracts.json`](../schemas/command-contracts.json). It
covers both `commands` (project commands) and `window_commands` (live-editor
commands with `scope: "window"`) and serves as the script API contract for
PCBcraft's Starlark script mode.

> **Current scope:** This slice delivers the deterministic generator, the
> committed `.pyi` stub, and the CI drift check. It adds zero catalog commands
> and makes no engine runtime behavior changes. The embedded Starlark runtime
> (`starlark` 0.14.x / `starlark-rust`, with top-level statements enabled;
> `getrandom` 0.4 `wasm_js` on `wasm32-unknown-unknown`) registers these exact
> namespace and command names in a separate slice.

## Calling conventions

- **Exact dotted command names:** Every command in
  [`command-contracts.json`](../schemas/command-contracts.json) has the form
  `<namespace>.<command>` and is exposed under that exact namespace object
  (for example `pcb.add_via(...)`, `schematic.draw_wire(...)`, `edit.undo()`,
  and `ui.drag(...)`).
- **Project vs window namespaces:** Namespaces whose commands come from
  `commands` (such as `annotate`, `edit`, `library`, `net_classes`, `nets`,
  `pcb`, `project`, `schematic`, `sheet`) work in headless and live sessions.
  Namespaces whose commands come from `window_commands` (`app`, `arrangement`,
  `file`, `ui`, `view`, `window`) have `scope: "window"` and require a live
  editor (see [MCP command API](command-api.md#error-codes)).
- **Keyword-only parameters:** Every command with parameters uses `*` so all
  arguments are passed by keyword, matching JSON object semantics. Required
  parameters are listed first (sorted alphabetically), followed by optional
  parameters (sorted alphabetically).
- **Optional vs nullable:**
  - An optional parameter has a default (`= ...`, or its JSON Schema scalar
    default such as `auto_heal: bool = True` or `button: Literal["left", "middle", "right"] = "left"`)
    and may be omitted from the call.
  - `| None` appears **only** when the JSON Schema explicitly accepts `null`
    (for example `type: ["string", "null"]`, an `enum` containing `null`, or a
    `oneOf`/`anyOf` branch with `type: "null"`). Passing `None` to a
    non-nullable optional parameter is invalid.
- **Return value:** Every command returns `CommandResult` (`dict[str, Any]`),
  matching the JSON object results documented in
  [MCP command API](command-api.md) and [Headless MCP](headless-mcp.md).
- **API version constant:** `COMMAND_API_VERSION` mirrors `command_api_version`
  from [`command-contracts.json`](../schemas/command-contracts.json).

### Reserved-keyword parameter escaping

Top-level JSON parameter names that collide with Python or Starlark reserved
keywords cannot appear verbatim as keyword argument names in `.pyi` signatures
or Starlark calls. The generator preserves all valid non-keyword parameter
names first, then escapes each reserved keyword with a trailing underscore
(appending additional underscores only if needed to avoid colliding with
another parameter on the same command). Escaped parameters are noted in the
command's docstring in the stub.

In the current contract, eight commands have escaped top-level parameters:

| Command | Script parameter | Wire JSON parameter |
| --- | --- | --- |
| `net_classes.remove` | `class_` | `"class"` |
| `net_classes.update` | `class_` | `"class"` |
| `pcb.measure_routes` | `from_` | `"from"` |
| `pcb.plan_route` | `from_` | `"from"` |
| `pcb.unroute_connection` | `from_` | `"from"` |
| `schematic.connect_pins` | `from_` | `"from"` |
| `schematic.draw_wire` | `from_` | `"from"` |
| `ui.drag` | `from_` | `"from"` |

Inside nested dicts (represented as `TypedDict`s), wire keys such as `"class"`,
`"def"`, and `"package.pad.not_in_footprint"` are ordinary string dictionary
keys in Starlark and use Python's functional `TypedDict("Name", { ... })` form
in the stub so no key renaming is needed.

## JSON Schema to `.pyi` type mapping

| JSON Schema construct | Generated `.pyi` type | Starlark value |
| --- | --- | --- |
| `type: "string"` | `str` | `str` |
| `type: "integer"` | `int` | `int` |
| `type: "number"` | `int \| float` | `int` or `float` |
| `type: "boolean"` | `bool` | `bool` |
| `type: "null"` | `None` | `None` |
| `{}` (untyped schema) | `Any` | any JSON-compatible value |
| `type: ["T", "null"]` | `T \| None` | `T` or `None` |
| `const: v` | `Literal[v]` (`None` for `null`, `float` for floats) | exact constant |
| `enum: [...]` | sorted `Literal[...]` (plus `\| None` if `null` is allowed) | one of the enum values |
| `type: "array"` + `items` | `list[T]` | `list` of `T` |
| `type: "array"` + closed `prefixItems` | `tuple[T1, T2, ...]` | fixed-length sequence |
| `type: "object"` + `properties` | named `TypedDict` (`NotRequired[T]` for optional fields) | `dict` with string keys |
| `type: "object"` + `additionalProperties: schema` | `dict[str, T]` | `dict` mapping `str` to `T` |
| `type: "object"` (unstructured) | `dict[str, Any]` | `dict` |
| `oneOf` / `anyOf` | sorted union `A \| B` (merged `TypedDict` variants when refining an outer object) | value matching a branch |
| Top-level `params` with `oneOf` / `anyOf` | `@overload` method signatures (for example `app.library_pin_remap`) | keyword call matching a branch |
| `allOf` + `if` / `then` on an object | merges unconditional properties/required keys and includes conditional properties as `NotRequired[T]` | `dict` |
| Local `$ref` (`#/$defs/...`, `#/definitions/...`) | resolved target type (with cycle guard for recursive schemas) | target value |

## Using the interface

### For AI agents

Read [`docs/schemas/pcbcraft_commands.pyi`](../schemas/pcbcraft_commands.pyi)
instead of parsing raw JSON Schema when authoring command calls or Starlark
scripts. Namespace classes (`_PcbNamespace`, `_SchematicNamespace`,
`_UiNamespace`, and so on) list every command signature in sorted order, and
the `TypedDict` definitions at the top of the file show the exact required and
optional keys for every nested payload.

Example Starlark script calling the generated API:

```python
preview = annotate.preview(expected_revision=rev)
wire = schematic.draw_wire(
    bends=[],
    expected_revision=rev,
    from_={"symbol": "symbol-1", "terminal": "1"},
    to={"symbol": "symbol-2", "terminal": "1"},
)
via = pcb.add_via(
    at={"x_nm": 1000000, "y_nm": 2000000},
    board=board_id,
    expected_revision=wire["revision"],
)
```

### For script authors and editors

The stub uses standard PEP 484 / PEP 589 / PEP 604 / PEP 655 syntax
(`typing.NotRequired`, and `typing.Never` for unsatisfiable schemas) and
targets Python 3.11+ for static type-checking (matching CI's Python 3.12). Add
`docs/schemas` to your editor's stub search path (`stubPath` in Pyright or
`MYPYPATH` in mypy) to get completions and static checks for
`pcbcraft_commands`, or import namespaces and `TypedDict` types from
`pcbcraft_commands` in type-checking contexts.

## Regenerating and CI drift check

[`scripts/generate_command_interface.py`](../../scripts/generate_command_interface.py)
is deterministic (sorted namespaces, commands, parameters, `TypedDict`s, fields,
literals, and unions) and uses only the Python standard library.

After changing [`docs/schemas/command-contracts.json`](../schemas/command-contracts.json),
regenerate the committed stub:

```sh
python3 scripts/generate_command_interface.py --write
```

Verify there is no drift without modifying files (exits `1` with a unified diff
if out of date):

```sh
python3 scripts/generate_command_interface.py --check
```

Run the fast drift and schema-mapping test suite locally:

```sh
python3 -B -m unittest discover -s scripts -p 'test_command_interface.py'
```

CI executes [`scripts/test_command_interface.py`](../../scripts/test_command_interface.py)
automatically in the `library-schemas` and `windows-tests` jobs via
`python -B -m unittest discover -s scripts -p 'test_*.py'`. The drift test
regenerates the `.pyi` stub into an in-memory buffer and fails with a unified
diff whenever `docs/schemas/command-contracts.json` changes without
regenerating `docs/schemas/pcbcraft_commands.pyi`.
