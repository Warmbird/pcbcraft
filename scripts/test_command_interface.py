"""Drift check, `.d.ts` syntax validation, and unit tests for the generated JavaScript/TypeScript command interface."""
from __future__ import annotations

import copy
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import generate_command_interface as gen

ROOT = SCRIPTS_DIR.parent
CONTRACTS = ROOT / "docs/schemas/command-contracts.json"
DECLARATION_FILE = ROOT / "docs/schemas/pcbcraft_commands.d.ts"
LEGACY_PYI_STUB = ROOT / "docs/schemas/pcbcraft_commands.pyi"


def reverse_keys(value):
    """Recursively reverse every dict's insertion order and enum/required list order."""
    if isinstance(value, dict):
        items = list(value.items())
        items.reverse()
        return {
            k: (list(reversed(v)) if k in ("required", "enum") and isinstance(v, list) else reverse_keys(v))
            for k, v in items
        }
    if isinstance(value, list):
        return [reverse_keys(item) for item in value]
    return value


def collect_declared_commands(program: gen.DtsProgram) -> dict[str, tuple[tuple[gen.DtsParam, ...], str]]:
    """Walk all top-level namespace bindings and functions in a parsed `.d.ts` and collect dotted command IDs."""
    found: dict[str, tuple[tuple[gen.DtsParam, ...], str]] = {}

    def walk_namespace(prefix: str, iface_name: str) -> None:
        iface = program.interfaces[iface_name]
        for prop in iface.properties:
            if prop.type_expr in program.interfaces and prop.type_expr.endswith("Namespace"):
                walk_namespace(f"{prefix}.{prop.name}", prop.type_expr)
        for method in iface.methods:
            found[f"{prefix}.{method.name}"] = (method.params, method.return_type)

    for const_name, const_decl in program.consts.items():
        if const_name == "COMMAND_API_VERSION":
            continue
        if const_decl.type_expr in program.interfaces and const_decl.type_expr.endswith("Namespace"):
            walk_namespace(const_name, const_decl.type_expr)

    for func_name, decls in program.functions.items():
        if len(decls) == 1:
            found[func_name] = (decls[0].params, decls[0].return_type)

    return found


def resolve_object_property_sets(
    program: gen.DtsProgram,
    type_expr: str,
) -> list[tuple[set[str], set[str]]]:
    """Return `(required_props, optional_props)` for each object interface in a params type or union."""
    if type_expr in program.type_aliases:
        type_expr = program.type_aliases[type_expr].type_expr
    variants: list[tuple[set[str], set[str]]] = []
    for part in gen.split_union_parts(type_expr):
        if part in program.interfaces:
            iface = program.interfaces[part]
            req = {p.name for p in iface.properties if not p.optional}
            opt = {p.name for p in iface.properties if p.optional}
            variants.append((req, opt))
    return variants


class CommandInterfaceDriftTests(unittest.TestCase):
    """Fast CI drift check, `.d.ts` syntax validation, and whole-contract integrity verification."""

    @classmethod
    def setUpClass(cls):
        """Load the committed contract snapshot and `.d.ts` declaration once for drift tests."""
        cls.contracts = gen.load_contracts(CONTRACTS)
        cls.regenerated = gen.generate_interface(cls.contracts)
        cls.committed = DECLARATION_FILE.read_text(encoding="utf-8")

    def test_committed_interface_matches_command_contracts(self):
        """Regenerating from `command-contracts.json` into memory must match the committed `.d.ts`."""
        if self.committed != self.regenerated:
            diff = gen.diff_interface(self.regenerated, self.committed, "docs/schemas/pcbcraft_commands.d.ts")
            self.fail(
                "docs/schemas/pcbcraft_commands.d.ts is out of sync with docs/schemas/command-contracts.json.\n"
                "Regenerate with: python3 scripts/generate_command_interface.py --write\n\n"
                + diff
            )

    def test_committed_interface_passes_dts_syntax_validation_and_replaces_pyi(self):
        """Committed `.d.ts` parses cleanly with zero unresolved symbols, and legacy `.pyi` is absent."""
        self.assertFalse(LEGACY_PYI_STUB.exists(), "Legacy docs/schemas/pcbcraft_commands.pyi must be removed")
        program = gen.validate_dts(self.committed)
        self.assertIn("COMMAND_API_VERSION", program.consts)
        self.assertEqual(
            program.consts["COMMAND_API_VERSION"].type_expr,
            str(self.contracts["command_api_version"]),
        )
        self.assertIn("CommandResult", program.interfaces)
        self.assertNotIn("starlark", self.committed.lower())

    def test_regeneration_is_deterministic_under_reordered_json(self):
        """Reordering JSON object keys, `required`, and `enum` arrays produces zero diff."""
        second = gen.generate_interface(self.contracts)
        self.assertEqual(self.regenerated, second)

        reordered = reverse_keys(copy.deepcopy(self.contracts))
        from_reordered = gen.generate_interface(reordered)
        self.assertEqual(self.regenerated, from_reordered)

    def test_cli_check_passes_when_current_and_reports_diff_on_drift(self):
        """`--check` succeeds on matching files and fails with a clear unified diff on drift."""
        self.assertEqual(
            gen.main(["--check", "--input", str(CONTRACTS), "--output", str(DECLARATION_FILE)]),
            0,
        )

        with tempfile.TemporaryDirectory(prefix="pcbcraft-iface-drift-") as tmpdir:
            tmp = Path(tmpdir)
            drifted_contracts = copy.deepcopy(self.contracts)
            drifted_contracts["commands"]["edit.undo"]["params"]["properties"]["reason"] = {"type": "string"}
            drifted_input = tmp / "command-contracts.json"
            drifted_input.write_text(json.dumps(drifted_contracts, indent=2) + "\n", encoding="utf-8")

            stderr = io.StringIO()
            with patch("sys.stderr", stderr):
                rc = gen.main(["--check", "--input", str(drifted_input), "--output", str(DECLARATION_FILE)])
            self.assertEqual(rc, 1)
            msg = stderr.getvalue()
            self.assertIn("out of date", msg)
            self.assertIn("reason?: string;", msg)
            self.assertIn("--- ", msg)
            self.assertIn("+++ ", msg)

            missing_output = tmp / "missing.d.ts"
            stderr_missing = io.StringIO()
            with patch("sys.stderr", stderr_missing):
                rc_missing = gen.main(["--check", "--input", str(CONTRACTS), "--output", str(missing_output)])
            self.assertEqual(rc_missing, 1)
            self.assertIn("Missing generated interface", stderr_missing.getvalue())

    def test_every_command_and_window_command_is_present_with_exact_options_shape(self):
        """Every entry in `commands` and `window_commands` appears under its exact namespace and options object."""
        program = gen.validate_dts(self.committed)
        found_commands = collect_declared_commands(program)

        expected_commands: dict[str, dict] = {}
        for section in ("commands", "window_commands"):
            for cmd_id, entry in self.contracts[section].items():
                expected_commands[cmd_id] = entry

        self.assertEqual(set(found_commands.keys()), set(expected_commands.keys()))

        # Reserved-word method names (`project.new`, `sheet.delete`, `arrangement.delete`) remain intact.
        project_methods = {m.name: m for m in program.interfaces["ProjectNamespace"].methods}
        self.assertIn("new", project_methods)
        self.assertTrue(project_methods["new"].quoted, 'project.new must be quoted as `"new"` in TS interface')
        self.assertIn("delete", {m.name for m in program.interfaces["SheetNamespace"].methods})
        self.assertIn("delete", {m.name for m in program.interfaces["ArrangementNamespace"].methods})

        for cmd_id, entry in sorted(expected_commands.items()):
            params_list, return_type = found_commands[cmd_id]
            self.assertEqual(return_type, "CommandResult", f"{cmd_id}: unexpected return type")

            params_schema = entry["params"]
            props = params_schema.get("properties", {})
            required = set(params_schema.get("required", []))
            addl = params_schema.get("additionalProperties")

            if not props and "oneOf" not in params_schema and "anyOf" not in params_schema and addl is False:
                self.assertEqual(len(params_list), 0, f"{cmd_id}: expected 0 parameters for closed empty object")
                continue

            self.assertEqual(len(params_list), 1, f"{cmd_id}: expected exactly 1 typed options parameter")
            opt_param = params_list[0]
            self.assertEqual(opt_param.name, "options", f"{cmd_id}: options parameter must be named `options`")

            if "oneOf" in params_schema or "anyOf" in params_schema:
                variants = resolve_object_property_sets(program, opt_param.type_expr)
                self.assertGreater(len(variants), 1, f"{cmd_id}: expected discriminated union options type")
                union_props: set[str] = set()
                for req_set, opt_set in variants:
                    union_props |= req_set | opt_set
                self.assertEqual(union_props, set(props.keys()), f"{cmd_id}: union options properties mismatch")
                continue

            variants = resolve_object_property_sets(program, opt_param.type_expr)
            self.assertEqual(len(variants), 1, f"{cmd_id}: expected single options interface")
            actual_req, actual_opt = variants[0]
            expected_req = {k for k in props if k in required}
            expected_opt = {k for k in props if k not in required}
            self.assertEqual(actual_req, expected_req, f"{cmd_id}: required options properties mismatch")
            self.assertEqual(actual_opt, expected_opt, f"{cmd_id}: optional options properties mismatch")
            self.assertEqual(
                opt_param.optional,
                len(expected_req) == 0,
                f"{cmd_id}: options parameter optionality mismatch",
            )


class DtsValidatorUnitTests(unittest.TestCase):
    """Tests proving the pure-Python `.d.ts` syntax validator rejects invalid TypeScript declarations."""

    def test_rejects_malformed_dts_constructs(self):
        """Missing semicolons, unquoted non-ident properties, construct-sig `new`, and bad bindings fail."""
        bad_samples = [
            # Missing semicolon
            "interface Foo { a: string }",
            # Unterminated string literal
            'type Bad = "unterminated;',
            # Unterminated block comment
            "/* unclosed comment\ninterface Foo {}",
            # Unquoted dotted property name
            "interface Foo { a.b: string; }",
            # Unquoted hyphenated property name
            "interface Foo { a-b: string; }",
            # Unquoted `new(...)` method signature (would be a construct signature in TS)
            "interface ProjectNamespace { new(): CommandResult; }\ninterface CommandResult { [key: string]: unknown; }",
            # Reserved keyword as top-level binding
            "declare const class: Foo;\ninterface Foo {}",
            "declare function delete(): void;",
            # Wrong generic arity
            "interface Foo { m: Record<string>; }",
            # Bare generic without type arguments
            "interface Foo { m: Record; }",
            # Dangling union separator
            "type Bad = string |;",
            # Duplicate interface declaration
            "interface Foo { a: string; }\ninterface Foo { b: number; }",
            # Duplicate property name
            "interface Foo { a: string; a: number; }",
            # Unresolved type reference
            "interface Foo { a: MissingType; }",
        ]
        for sample in bad_samples:
            with self.subTest(sample=sample):
                with self.assertRaises(gen.DtsSyntaxError):
                    gen.validate_dts(sample)


class SchemaMappingUnitTests(unittest.TestCase):
    """Focused tests for every JSON Schema construct and edge case."""

    def contract(self, commands: dict, window_commands: dict | None = None, version: int = 1) -> dict:
        """Build a minimal synthetic contract snapshot for unit tests."""
        return {
            "command_api_version": version,
            "commands": commands,
            "window_commands": window_commands or {},
        }

    def test_primitives_nullable_and_defaults(self):
        """Primitive JSON Schema types, nullable unions, optional `?:`, and `@default` JSDoc map accurately."""
        dts = gen.generate_interface(
            self.contract(
                {
                    "demo.types": {
                        "params": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {
                                "s": {"type": "string"},
                                "i": {"type": "integer"},
                                "n": {"type": "number"},
                                "b": {"type": "boolean"},
                                "z": {"type": "null"},
                                "u": {},
                                "ns": {"type": ["string", "null"]},
                                "opt_s": {"type": "string"},
                                "opt_default_bool": {"type": "boolean", "default": True},
                                "opt_default_str": {"type": "string", "default": "left"},
                                "opt_default_obj": {"type": "object", "default": {"a": 1}},
                            },
                            "required": ["s", "i", "n", "b", "z", "u", "ns"],
                        }
                    }
                }
            )
        )
        self.assertIn("    b: boolean;", dts)
        self.assertIn("    i: number;", dts)
        self.assertIn("    n: number;", dts)
        self.assertIn("    ns: string | null;", dts)
        self.assertIn("    s: string;", dts)
        self.assertIn("    u: unknown;", dts)
        self.assertIn("    z: null;", dts)
        # Optional non-nullable uses `?:` without `| null`.
        self.assertIn("    opt_s?: string;", dts)
        self.assertNotIn("opt_s?: string | null", dts)
        self.assertIn("    /** @default true */\n    opt_default_bool?: boolean;", dts)
        self.assertIn('    /** @default "left" */\n    opt_default_str?: string;', dts)
        self.assertIn('    /** @default {"a": 1} */\n    opt_default_obj?: Record<string, unknown>;', dts)

    def test_enum_and_const_including_bool_vs_int_and_null(self):
        """`const` and `enum` emit sorted TS literal unions without conflating `true` and `1`."""
        dts = gen.generate_interface(
            self.contract(
                {
                    "demo.literals": {
                        "params": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {
                                "c_str": {"const": "net"},
                                "c_int": {"const": 1},
                                "c_bool": {"const": False},
                                "c_null": {"const": None},
                                "c_float": {"const": 1.5},
                                "e_mixed": {"enum": ["b", "a", 1, True, None]},
                                "e_empty": {"enum": []},
                            },
                            "required": ["c_str", "c_int", "c_bool", "c_null", "c_float", "e_mixed", "e_empty"],
                        }
                    }
                }
            )
        )
        self.assertIn('    c_str: "net";', dts)
        self.assertIn("    c_int: 1;", dts)
        self.assertIn("    c_bool: false;", dts)
        self.assertIn("    c_null: null;", dts)
        self.assertIn("    c_float: 1.5;", dts)
        self.assertIn('    e_mixed: true | 1 | "a" | "b" | null;', dts)
        self.assertIn("    e_empty: never;", dts)

    def test_arrays_tuples_nested_objects_and_property_quoting(self):
        """Arrays, tuples, maps, nullable objects, unquoted keywords, and quoted non-JS-identifiers map cleanly."""
        dts = gen.generate_interface(
            self.contract(
                {
                    "demo.structures": {
                        "params": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {
                                "class": {"type": "string"},
                                "from": {"type": "string"},
                                "items_list": {"type": "array", "items": {"type": "integer"}},
                                "fixed_tuple": {
                                    "type": "array",
                                    "prefixItems": [{"type": "string"}, {"type": "integer"}],
                                    "items": False,
                                },
                                "open_tuple": {
                                    "type": "array",
                                    "prefixItems": [{"type": "string"}],
                                    "items": {"type": "boolean"},
                                },
                                "str_map": {"type": "object", "additionalProperties": {"type": "string"}},
                                "nullable_obj": {
                                    "type": ["object", "null"],
                                    "additionalProperties": False,
                                    "properties": {"x": {"type": "integer"}},
                                    "required": ["x"],
                                },
                                "dotted_obj": {
                                    "type": "object",
                                    "additionalProperties": False,
                                    "properties": {
                                        "a.b": {"enum": ["warn", "err"]},
                                        "foo-bar": {"type": "boolean"},
                                        "123": {"type": "integer"},
                                        "def": {"type": "string"},
                                    },
                                    "required": ["def"],
                                },
                            },
                            "required": ["class", "from"],
                        }
                    }
                }
            )
        )
        # No keyword escaping: `class` and `from` stay verbatim.
        self.assertIn("    class: string;", dts)
        self.assertIn("    from: string;", dts)
        self.assertNotIn("class_", dts)
        self.assertNotIn("from_", dts)
        # Arrays (with union parenthesization), tuples, records, nullable interface, quoted non-JS-ident keys.
        self.assertIn("    items_list?: number[];", dts)
        self.assertIn("    fixed_tuple?: [string, number];", dts)
        self.assertIn("    open_tuple?: (boolean | string)[];", dts)
        self.assertIn("    str_map?: Record<string, string>;", dts)
        self.assertIn("    nullable_obj?: DemoStructuresNullableObj | null;", dts)
        self.assertIn('    "a.b"?: "err" | "warn";', dts)
        self.assertIn('    "foo-bar"?: boolean;', dts)
        self.assertIn('    "123"?: number;', dts)
        self.assertIn("    def: string;", dts)

    def test_oneof_anyof_allof_and_top_level_discriminated_union(self):
        """`oneOf`/`anyOf` unions, object refinements, and top-level `oneOf` emit discriminated unions cleanly."""
        dts = gen.generate_interface(
            self.contract(
                {
                    "demo.unions": {
                        "params": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {
                                "phase": {"enum": ["preview", "apply"], "type": "string"},
                                "payload": {
                                    "oneOf": [
                                        {
                                            "type": "object",
                                            "additionalProperties": False,
                                            "properties": {"kind": {"const": "a"}, "v": {"type": "integer"}},
                                            "required": ["kind", "v"],
                                        },
                                        {
                                            "type": "object",
                                            "additionalProperties": False,
                                            "properties": {"kind": {"const": "b"}, "s": {"type": "string"}},
                                            "required": ["kind", "s"],
                                        },
                                    ]
                                },
                                "metric": {
                                    "type": "object",
                                    "additionalProperties": False,
                                    "properties": {
                                        "a": {"type": "integer"},
                                        "b": {"type": "string"},
                                        "src": {
                                            "type": "object",
                                            "additionalProperties": False,
                                            "properties": {"doc": {"type": "string"}},
                                            "required": ["doc"],
                                        },
                                    },
                                    "required": ["src"],
                                    "anyOf": [{"required": ["a"]}, {"required": ["b"]}],
                                },
                                "token": {"type": "string"},
                            },
                            "required": ["phase"],
                            "oneOf": [
                                {"properties": {"phase": {"const": "preview"}}, "required": ["payload"], "not": {"required": ["token"]}},
                                {"properties": {"phase": {"const": "apply"}}, "required": ["token"], "not": {"required": ["payload"]}},
                            ],
                        }
                    }
                }
            )
        )
        self.assertIn(
            "type DemoUnionsParams = DemoUnionsParamsApply | DemoUnionsParamsPreview;",
            dts,
        )
        self.assertIn("    unions(options: DemoUnionsParams): CommandResult;", dts)
        self.assertIn('    phase: "preview";', dts)
        self.assertIn('    phase: "apply";', dts)
        self.assertIn("    payload: DemoUnionsPayloadA | DemoUnionsPayloadB;", dts)
        self.assertIn("DemoUnionsMetricWithA", dts)
        self.assertIn("DemoUnionsMetricWithB", dts)
        # Shared sub-object `src` should not duplicate as `DemoUnionsMetricSrc2`.
        self.assertIn("interface DemoUnionsMetricSrc {", dts)
        self.assertNotIn("DemoUnionsMetricSrc2", dts)

    def test_multitype_with_properties_and_anyof_oneof(self):
        """Multi-type arrays combined with `properties` and `anyOf`/`oneOf` preserve `| null` and non-object types."""
        dts = gen.generate_interface(
            self.contract(
                {
                    "demo.nullable_anyof": {
                        "params": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {
                                "cfg": {
                                    "type": ["object", "null"],
                                    "additionalProperties": False,
                                    "properties": {
                                        "a": {"type": "integer"},
                                        "b": {"type": "string"},
                                    },
                                    "anyOf": [{"required": ["a"]}, {"required": ["b"]}],
                                },
                                "str_or_obj": {
                                    "type": ["object", "string"],
                                    "additionalProperties": False,
                                    "properties": {
                                        "a": {"type": "integer"},
                                        "b": {"type": "string"},
                                    },
                                    "oneOf": [{"required": ["a"]}, {"required": ["b"]}],
                                },
                                "arr_or_obj": {
                                    "type": ["object", "array"],
                                    "additionalProperties": False,
                                    "items": {"type": "integer"},
                                    "properties": {
                                        "a": {"type": "integer"},
                                        "b": {"type": "string"},
                                    },
                                    "anyOf": [{"required": ["a"]}, {"required": ["b"]}],
                                },
                                "typed_branches": {
                                    "type": ["object", "string"],
                                    "additionalProperties": False,
                                    "properties": {"a": {"type": "integer"}},
                                    "oneOf": [
                                        {"type": "object", "required": ["a"]},
                                        {"type": "string", "const": "auto"},
                                    ],
                                },
                                "untyped_with_null": {
                                    "additionalProperties": False,
                                    "properties": {"a": {"type": "integer"}},
                                    "anyOf": [{"required": ["a"]}, {"type": "null"}],
                                },
                                "narrowed_nullable_const": {
                                    "type": ["string", "null"],
                                    "oneOf": [{"const": "x"}, {"const": "y"}],
                                },
                            },
                            "required": [
                                "cfg",
                                "str_or_obj",
                                "arr_or_obj",
                                "typed_branches",
                                "untyped_with_null",
                                "narrowed_nullable_const",
                            ],
                        }
                    }
                }
            )
        )
        self.assertIn(
            "    cfg: DemoNullableAnyofCfgWithA | DemoNullableAnyofCfgWithB | null;",
            dts,
        )
        self.assertIn(
            "    str_or_obj: DemoNullableAnyofStrOrObjWithA | DemoNullableAnyofStrOrObjWithB | string;",
            dts,
        )
        self.assertIn(
            "    arr_or_obj: DemoNullableAnyofArrOrObjWithA | DemoNullableAnyofArrOrObjWithB | number[];",
            dts,
        )
        self.assertIn(
            '    typed_branches: DemoNullableAnyofTypedBranches | "auto";',
            dts,
        )
        self.assertIn(
            "    untyped_with_null: DemoNullableAnyofUntypedWithNull | null;",
            dts,
        )
        self.assertIn(
            '    narrowed_nullable_const: "x" | "y";',
            dts,
        )

    def test_defs_and_recursive_ref_and_allof_if_then(self):
        """Local `$defs`/`$ref` cycles and `allOf` `if`/`then` properties emit valid self-referential interfaces."""
        dts = gen.generate_interface(
            self.contract(
                {
                    "demo.refs": {
                        "params": {
                            "type": "object",
                            "additionalProperties": False,
                            "$defs": {
                                "Node": {
                                    "type": "object",
                                    "additionalProperties": False,
                                    "properties": {
                                        "name": {"type": "string"},
                                        "children": {"type": "array", "items": {"$ref": "#/$defs/Node"}},
                                    },
                                    "required": ["name"],
                                }
                            },
                            "properties": {
                                "tree": {"$ref": "#/$defs/Node"},
                                "action": {
                                    "type": "object",
                                    "properties": {"op": {"enum": ["set", "clear"], "type": "string"}},
                                    "required": ["op"],
                                    "allOf": [
                                        {
                                            "if": {"properties": {"op": {"const": "set"}}, "required": ["op"]},
                                            "then": {"properties": {"val": {"type": "integer"}}, "required": ["val"]},
                                        }
                                    ],
                                },
                            },
                            "required": ["tree"],
                        }
                    }
                }
            )
        )
        self.assertIn("interface DemoRefsTree {", dts)
        self.assertIn("    children?: DemoRefsTree[];", dts)
        self.assertIn("interface DemoRefsAction {", dts)
        self.assertIn("    val?: number;", dts)

    def test_open_additional_properties_and_per_command_result_interface(self):
        """Open objects emit TS-compatible index signatures and optional `result` schemas emit `<Cmd>Result`."""
        dts = gen.generate_interface(
            self.contract(
                {
                    "demo.open": {
                        "params": {
                            "type": "object",
                            "properties": {
                                "count": {"type": "integer"},
                            },
                            "additionalProperties": {"type": "string"},
                        },
                        "result": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {
                                "ok": {"type": "boolean"},
                                "revision": {"type": "integer"},
                            },
                            "required": ["ok", "revision"],
                        },
                    }
                }
            )
        )
        self.assertIn("    [key: string]: number | string | undefined;", dts)
        self.assertIn("    count?: number;", dts)
        self.assertIn("interface DemoOpenResult {", dts)
        self.assertIn("    open(options?: DemoOpenParams): DemoOpenResult;", dts)

    def test_reserved_methods_mixed_namespace_and_deep_paths(self):
        """Reserved method names (`new`, `delete`), mixed namespaces, and 1- or 3-segment IDs emit valid `.d.ts`."""
        dts = gen.generate_interface(
            self.contract(
                {
                    "ping": {"params": {"type": "object", "additionalProperties": False, "properties": {}, "required": []}},
                    "mixed.new": {
                        "params": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {"name": {"type": "string"}},
                            "required": [],
                        }
                    },
                    "mixed.delete": {
                        "params": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {"id": {"type": "string"}},
                            "required": ["id"],
                        }
                    },
                    "deep.sub.action": {
                        "params": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {"id": {"type": "integer"}},
                            "required": ["id"],
                        }
                    },
                },
                {
                    "mixed.window_op": {
                        "scope": "window",
                        "params": {"type": "object", "additionalProperties": False, "properties": {}, "required": []},
                    }
                },
            )
        )
        self.assertIn("declare function ping(): CommandResult;", dts)
        self.assertIn('    "new"(options?: MixedNewParams): CommandResult;', dts)
        self.assertIn("    delete(options: MixedDeleteParams): CommandResult;", dts)
        self.assertIn("    readonly sub: DeepSubNamespace;", dts)
        self.assertIn("Window command `mixed.window_op` (scope: `window`).", dts)

    def test_rejects_invalid_contracts(self):
        """Duplicate command IDs, invalid API versions, keyword top-level namespaces, and duplicate JSON keys fail."""
        with self.assertRaises(ValueError):
            gen.generate_interface(
                self.contract(
                    {"dup.cmd": {"params": {"type": "object", "properties": {}, "required": []}}},
                    {"dup.cmd": {"scope": "window", "params": {"type": "object", "properties": {}, "required": []}}},
                )
            )
        with self.assertRaises(ValueError):
            gen.generate_interface(self.contract({}, version=0))
        with self.assertRaises(ValueError):
            gen.generate_interface(self.contract({"class.bad": {"params": {"type": "object", "properties": {}, "required": []}}}))
        with self.assertRaises(ValueError):
            gen.generate_interface(self.contract({"ok.bad-name": {"params": {"type": "object", "properties": {}, "required": []}}}))
        with self.assertRaises(ValueError):
            gen.distinct_object([("a", 1), ("a", 2)])


if __name__ == "__main__":
    unittest.main()
