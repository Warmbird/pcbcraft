"""Drift check and unit tests for the generated Starlark `.pyi` command interface."""
from __future__ import annotations

import ast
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
STUB = ROOT / "docs/schemas/pcbcraft_commands.pyi"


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


def extract_stub_symbols(source: str) -> tuple[dict[str, dict[str, list[ast.FunctionDef]]], set[str], set[str], set[str]]:
    """Parse a generated `.pyi` stub and return namespaces, defined types, imports, and referenced names."""
    tree = ast.parse(source, filename="pcbcraft_commands.pyi")

    typing_imports: set[str] = set()
    class_defs: dict[str, ast.ClassDef] = {}
    defined_types: set[str] = set()
    ns_bindings: dict[str, str] = {}
    top_funcs: dict[str, list[ast.FunctionDef]] = {}

    for node in tree.body:
        if isinstance(node, ast.ImportFrom) and node.module == "typing":
            for alias in node.names:
                typing_imports.add(alias.asname or alias.name)
        elif isinstance(node, ast.ClassDef):
            class_defs[node.name] = node
            defined_types.add(node.name)
        elif isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name):
            defined_types.add(node.targets[0].id)
        elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
            name = node.target.id
            if isinstance(node.annotation, ast.Name) and node.annotation.id.endswith("Namespace"):
                ns_bindings[name] = node.annotation.id
            else:
                defined_types.add(name)
        elif isinstance(node, ast.FunctionDef):
            top_funcs.setdefault(node.name, []).append(node)

    namespaces: dict[str, dict[str, list[ast.FunctionDef]]] = {}
    for ns_name, cls_name in ns_bindings.items():
        cls = class_defs[cls_name]
        methods: dict[str, list[ast.FunctionDef]] = {}
        for item in cls.body:
            if isinstance(item, ast.FunctionDef):
                methods.setdefault(item.name, []).append(item)
        namespaces[ns_name] = methods
    if top_funcs:
        namespaces[""] = top_funcs

    referenced_names: set[str] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load):
            referenced_names.add(node.id)

    return namespaces, defined_types, typing_imports, referenced_names


class CommandInterfaceDriftTests(unittest.TestCase):
    """Fast CI drift check and whole-contract integrity verification."""

    @classmethod
    def setUpClass(cls):
        """Load the committed contract snapshot and `.pyi` stub once for drift tests."""
        cls.contracts = gen.load_contracts(CONTRACTS)
        cls.regenerated = gen.generate_interface(cls.contracts)
        cls.committed = STUB.read_text(encoding="utf-8")

    def test_committed_interface_matches_command_contracts(self):
        """Regenerating from `command-contracts.json` into memory must match the committed `.pyi`."""
        if self.committed != self.regenerated:
            diff = gen.diff_interface(self.regenerated, self.committed, "docs/schemas/pcbcraft_commands.pyi")
            self.fail(
                "docs/schemas/pcbcraft_commands.pyi is out of sync with docs/schemas/command-contracts.json.\n"
                "Regenerate with: python3 scripts/generate_command_interface.py --write\n\n"
                + diff
            )

    def test_regeneration_is_deterministic_under_reordered_json(self):
        """Reordering JSON object keys, `required`, and `enum` arrays produces zero diff."""
        second = gen.generate_interface(self.contracts)
        self.assertEqual(self.regenerated, second)

        reordered = reverse_keys(copy.deepcopy(self.contracts))
        from_reordered = gen.generate_interface(reordered)
        self.assertEqual(self.regenerated, from_reordered)

    def test_cli_check_passes_when_current_and_reports_diff_on_drift(self):
        """`--check` succeeds on matching files and fails with a clear unified diff on drift."""
        self.assertEqual(gen.main(["--check", "--input", str(CONTRACTS), "--output", str(STUB)]), 0)

        with tempfile.TemporaryDirectory(prefix="pcbcraft-iface-drift-") as tmpdir:
            tmp = Path(tmpdir)
            drifted_contracts = copy.deepcopy(self.contracts)
            drifted_contracts["commands"]["edit.undo"]["params"]["properties"]["reason"] = {"type": "string"}
            drifted_input = tmp / "command-contracts.json"
            drifted_input.write_text(json.dumps(drifted_contracts, indent=2) + "\n", encoding="utf-8")

            stderr = io.StringIO()
            with patch("sys.stderr", stderr):
                rc = gen.main(["--check", "--input", str(drifted_input), "--output", str(STUB)])
            self.assertEqual(rc, 1)
            msg = stderr.getvalue()
            self.assertIn("out of date", msg)
            self.assertIn("reason: str = ...", msg)
            self.assertIn("--- ", msg)
            self.assertIn("+++ ", msg)

            missing_output = tmp / "missing.pyi"
            stderr_missing = io.StringIO()
            with patch("sys.stderr", stderr_missing):
                rc_missing = gen.main(["--check", "--input", str(CONTRACTS), "--output", str(missing_output)])
            self.assertEqual(rc_missing, 1)
            self.assertIn("Missing generated interface", stderr_missing.getvalue())

    def test_every_command_and_window_command_is_present_with_exact_parameters(self):
        """Every entry in `commands` and `window_commands` appears under its exact namespace and parameter shape."""
        namespaces, defined_types, typing_imports, referenced_names = extract_stub_symbols(self.committed)

        expected_commands: dict[str, dict] = {}
        for section in ("commands", "window_commands"):
            for cmd_id, entry in self.contracts[section].items():
                expected_commands[cmd_id] = entry

        found_commands: dict[str, list[ast.FunctionDef]] = {}
        for ns_name, methods in namespaces.items():
            for method_name, defs in methods.items():
                full_name = f"{ns_name}.{method_name}" if ns_name else method_name
                found_commands[full_name] = defs

        self.assertEqual(set(found_commands.keys()), set(expected_commands.keys()))

        builtins_allowed = {"str", "int", "float", "bool", "None", "list", "dict", "tuple"}
        known_symbols = defined_types | typing_imports | builtins_allowed
        unresolved = referenced_names - known_symbols
        self.assertEqual(unresolved, set(), f"Unresolved names in stub: {sorted(unresolved)}")
        unused_imports = typing_imports - referenced_names
        self.assertEqual(unused_imports, set(), f"Unused typing imports in stub: {sorted(unused_imports)}")

        for cmd_id, entry in sorted(expected_commands.items()):
            defs = found_commands[cmd_id]
            params = entry["params"]
            props = params.get("properties", {})
            required = set(params.get("required", []))
            if "oneOf" in params or "anyOf" in params:
                self.assertGreater(len(defs), 1, f"{cmd_id} expected @overload definitions")
                all_emitted_params: set[str] = set()
                for fn in defs:
                    self.assertEqual(len(fn.args.args), 1, f"{cmd_id}: positional params beyond self")
                    all_emitted_params.update(arg.arg for arg in fn.args.kwonlyargs)
                expected_map, _ = gen.assign_param_names(list(props))
                self.assertEqual(all_emitted_params, set(expected_map.values()), f"{cmd_id} overload params mismatch")
                continue

            self.assertEqual(len(defs), 1, f"{cmd_id} expected single definition")
            fn = defs[0]
            self.assertEqual(len(fn.args.args), 1, f"{cmd_id} must take only `self` positionally")
            kw_args = fn.args.kwonlyargs
            kw_defaults = fn.args.kw_defaults
            self.assertEqual(len(kw_args), len(props), f"{cmd_id} parameter count mismatch")

            expected_map, _ = gen.assign_param_names(list(props))
            expected_req = {expected_map[raw_name] for raw_name in props if raw_name in required}
            expected_opt = {expected_map[raw_name] for raw_name in props if raw_name not in required}

            actual_req = {arg.arg for arg, default in zip(kw_args, kw_defaults) if default is None}
            actual_opt = {arg.arg for arg, default in zip(kw_args, kw_defaults) if default is not None}
            self.assertEqual(actual_req, expected_req, f"{cmd_id} required params mismatch")
            self.assertEqual(actual_opt, expected_opt, f"{cmd_id} optional params mismatch")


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
        """Primitive JSON Schema types, nullable unions, optional `= ...`, and scalar defaults map accurately."""
        stub = gen.generate_interface(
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
        self.assertIn("b: bool,", stub)
        self.assertIn("i: int,", stub)
        self.assertIn("n: int | float,", stub)
        self.assertIn("ns: str | None,", stub)
        self.assertIn("s: str,", stub)
        self.assertIn("u: Any,", stub)
        self.assertIn("z: None,", stub)
        # Optional non-nullable uses `= ...` without `| None`.
        self.assertIn("opt_s: str = ...,", stub)
        self.assertIn("opt_default_bool: bool = True,", stub)
        self.assertIn('opt_default_str: str = "left",', stub)
        self.assertIn("opt_default_obj: dict[str, Any] = ...,", stub)

    def test_enum_and_const_including_bool_vs_int_and_null(self):
        """`const` and `enum` emit sorted `Literal[...]` without conflating `True` and `1`."""
        stub = gen.generate_interface(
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
        self.assertIn('c_str: Literal["net"],', stub)
        self.assertIn("c_int: Literal[1],", stub)
        self.assertIn("c_bool: Literal[False],", stub)
        self.assertIn("c_null: None,", stub)
        self.assertIn("c_float: float,", stub)
        self.assertIn('e_mixed: Literal[True, 1, "a", "b"] | None,', stub)
        self.assertIn("e_empty: Never,", stub)

    def test_arrays_tuples_nested_objects_and_keyword_keys(self):
        """Arrays, tuples, maps, nullable objects, keyword escaping, and functional `TypedDict`s map cleanly."""
        stub = gen.generate_interface(
            self.contract(
                {
                    "demo.structures": {
                        "params": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {
                                "class": {"type": "string"},
                                "from": {"type": "string"},
                                "from_": {"type": "integer"},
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
                                        "def": {"type": "string"},
                                    },
                                    "required": ["def"],
                                },
                            },
                            "required": ["class", "from", "from_"],
                        }
                    }
                }
            )
        )
        # Escaped top-level keyword params avoid colliding with existing `from_`.
        self.assertIn("class_: str,", stub)
        self.assertIn("from_: int,", stub)
        self.assertIn("from__: str,", stub)
        self.assertIn('Wire parameters: `class_` -> `"class"`, `from__` -> `"from"`.', stub)
        # Arrays, tuples, maps, nullable typed object, functional TypedDict for dotted/keyword keys.
        self.assertIn("items_list: list[int] = ...,", stub)
        self.assertIn("fixed_tuple: tuple[str, int] = ...,", stub)
        self.assertIn("open_tuple: list[bool | str] = ...,", stub)
        self.assertIn("str_map: dict[str, str] = ...,", stub)
        self.assertIn("nullable_obj: DemoStructuresNullableObj | None = ...,", stub)
        self.assertIn('DemoStructuresDottedObj = TypedDict(', stub)
        self.assertIn('"a.b": NotRequired[Literal["err", "warn"]],', stub)
        self.assertIn('"def": str,', stub)

    def test_oneof_anyof_allof_and_overloads(self):
        """`oneOf`/`anyOf` unions, object refinements, and top-level `@overload`s map without duplicate nested types."""
        stub = gen.generate_interface(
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
        self.assertIn("@overload", stub)
        self.assertIn('phase: Literal["preview"],', stub)
        self.assertIn('phase: Literal["apply"],', stub)
        self.assertIn("payload: DemoUnionsPayloadA | DemoUnionsPayloadB,", stub)
        self.assertIn("DemoUnionsMetricWithA", stub)
        self.assertIn("DemoUnionsMetricWithB", stub)
        # Shared sub-object `src` should not duplicate as `DemoUnionsMetricSrc2`.
        self.assertIn("class DemoUnionsMetricSrc(TypedDict):", stub)
        self.assertNotIn("DemoUnionsMetricSrc2", stub)

    def test_multitype_with_properties_and_anyof_oneof(self):
        """Multi-type arrays combined with `properties` and `anyOf`/`oneOf` preserve `| None` and non-object types."""
        stub = gen.generate_interface(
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
            "cfg: DemoNullableAnyofCfgWithA | DemoNullableAnyofCfgWithB | None,",
            stub,
        )
        self.assertIn(
            "str_or_obj: DemoNullableAnyofStrOrObjWithA | DemoNullableAnyofStrOrObjWithB | str,",
            stub,
        )
        self.assertIn(
            "arr_or_obj: DemoNullableAnyofArrOrObjWithA | DemoNullableAnyofArrOrObjWithB | list[int],",
            stub,
        )
        self.assertIn(
            'typed_branches: DemoNullableAnyofTypedBranches | Literal["auto"],',
            stub,
        )
        self.assertIn(
            "untyped_with_null: DemoNullableAnyofUntypedWithNull | None,",
            stub,
        )
        self.assertIn(
            'narrowed_nullable_const: Literal["x"] | Literal["y"],',
            stub,
        )
        # Collapsed `Never` branch must not leak an unused `Never` typing import.
        _, _, typing_imports, referenced_names = extract_stub_symbols(stub)
        self.assertEqual(typing_imports - referenced_names, set())

    def test_defs_and_recursive_ref_and_allof_if_then(self):
        """Local `$defs`/`$ref` cycles and `allOf` `if`/`then` properties emit valid self-referential stubs."""
        stub = gen.generate_interface(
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
        self.assertIn("class DemoRefsTree(TypedDict):", stub)
        self.assertIn("children: NotRequired[list[DemoRefsTree]]", stub)
        self.assertIn("class DemoRefsAction(TypedDict):", stub)
        self.assertIn("val: NotRequired[int]", stub)

    def test_self_param_mixed_namespace_and_deep_paths(self):
        """Commands with `self` params, mixed project/window namespaces, and 1- or 3-segment IDs emit valid stubs."""
        stub = gen.generate_interface(
            self.contract(
                {
                    "ping": {"params": {"type": "object", "properties": {}, "required": []}},
                    "mixed.project_op": {
                        "params": {
                            "type": "object",
                            "properties": {"self": {"type": "string"}},
                            "required": ["self"],
                        }
                    },
                    "deep.sub.action": {
                        "params": {"type": "object", "properties": {"id": {"type": "integer"}}, "required": ["id"]}
                    },
                },
                {
                    "mixed.window_op": {
                        "scope": "window",
                        "params": {"type": "object", "properties": {}, "required": []},
                    }
                },
            )
        )
        self.assertIn("def ping() -> CommandResult: ...", stub)
        self.assertIn("_self,\n        *,\n        self: str,", stub)
        self.assertIn("sub: _DeepSubNamespace", stub)
        self.assertIn("Window command `mixed.window_op` (scope: `window`).", stub)

    def test_rejects_invalid_contracts(self):
        """Duplicate command IDs, invalid API versions, keyword command segments, and duplicate JSON keys fail."""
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
            gen.distinct_object([("a", 1), ("a", 2)])


if __name__ == "__main__":
    unittest.main()
