"""Unit tests and freshness checks for generated Python plugin command bindings."""

from __future__ import annotations

import ast
import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest

import generate_python_command_bindings as gen


def _load_runtime_module(source: str, spy):
    """Execute generated runtime source in an isolated namespace with only `run` injected."""
    namespace = {"run": spy}
    exec(compile(source, "pcbcraft_commands.py", "exec"), namespace)
    return namespace


class PythonCommandBindingsTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.contracts = json.loads(
            gen.DEFAULT_CONTRACTS.read_text(encoding="utf-8"),
            object_pairs_hook=gen.distinct_object,
        )
        cls.allowlist = gen.load_plugin_allowlist(gen.DEFAULT_PLUGIN_HOST)
        cls.runtime_py, cls.stub_pyi = gen.generate_bindings(cls.contracts, cls.allowlist)

    def test_committed_files_are_fresh_and_deterministic(self) -> None:
        py_path = gen.DEFAULT_OUTPUT_DIR / "pcbcraft_commands.py"
        pyi_path = gen.DEFAULT_OUTPUT_DIR / "pcbcraft_commands.pyi"
        self.assertTrue(py_path.is_file(), f"Missing {py_path}")
        self.assertTrue(pyi_path.is_file(), f"Missing {pyi_path}")
        self.assertEqual(
            py_path.read_bytes(),
            self.runtime_py.encode("utf-8"),
            "plugins/python/pcbcraft_commands.py is stale; run `python -B scripts/generate_python_command_bindings.py --write`",
        )
        self.assertEqual(
            pyi_path.read_bytes(),
            self.stub_pyi.encode("utf-8"),
            "plugins/python/pcbcraft_commands.pyi is stale; run `python -B scripts/generate_python_command_bindings.py --write`",
        )
        # Running generation a second time produces byte-identical files.
        py_again, pyi_again = gen.generate_bindings(self.contracts, self.allowlist)
        self.assertEqual(self.runtime_py, py_again)
        self.assertEqual(self.stub_pyi, pyi_again)
        # Reordering every JSON object key in the contract produces byte-identical output.
        def reverse_dicts(obj):
            if isinstance(obj, dict):
                return {k: reverse_dicts(v) for k, v in reversed(list(obj.items()))}
            if isinstance(obj, list):
                return [reverse_dicts(x) for x in obj]
            return obj

        py_rev, pyi_rev = gen.generate_bindings(reverse_dicts(self.contracts), list(reversed(self.allowlist)))
        self.assertEqual(self.runtime_py, py_rev)
        self.assertEqual(self.stub_pyi, pyi_rev)
        # CLI --check succeeds on the committed files.
        self.assertEqual(gen.main(["--check"]), 0)

    def test_check_rejects_missing_stale_and_crlf_without_rewriting(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            base_args = ["--output-dir", str(out_dir)]
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                self.assertEqual(gen.main([*base_args, "--check"]), 1)
            self.assertIn("Missing generated file", stderr.getvalue())

            self.assertEqual(gen.main([*base_args, "--write"]), 0)
            self.assertEqual(gen.main([*base_args, "--check"]), 0)

            py_path = out_dir / "pcbcraft_commands.py"
            pyi_path = out_dir / "pcbcraft_commands.pyi"
            original_py = py_path.read_bytes()
            crlf_py = original_py.replace(b"\n", b"\r\n")
            py_path.write_bytes(crlf_py)
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                self.assertEqual(gen.main([*base_args, "--check"]), 1)
            self.assertEqual(py_path.read_bytes(), crlf_py)

            py_path.write_bytes(original_py)
            stale_pyi = pyi_path.read_bytes() + b"\n# stale\n"
            pyi_path.write_bytes(stale_pyi)
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                self.assertEqual(gen.main([*base_args, "--check"]), 1)
            self.assertIn("Stale generated file", stderr.getvalue())
            self.assertIn("-# stale", stderr.getvalue())
            self.assertEqual(pyi_path.read_bytes(), stale_pyi)

    def test_runtime_module_has_no_imports_and_no_type_annotations(self) -> None:
        tree = ast.parse(self.runtime_py)
        imports = [node for node in ast.walk(tree) if isinstance(node, (ast.Import, ast.ImportFrom))]
        self.assertEqual(imports, [], f"Runtime module must have zero imports, found: {imports}")
        ann_assigns = [node for node in ast.walk(tree) if isinstance(node, ast.AnnAssign)]
        self.assertEqual(ann_assigns, [], "Type annotations belong only in the .pyi stub")
        for node in ast.walk(tree):
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                self.assertIsNone(node.returns, f"Return annotation in runtime function {node.name}")
                for arg in (
                    *node.args.posonlyargs,
                    *node.args.args,
                    *node.args.kwonlyargs,
                    *([node.args.vararg] if node.args.vararg else []),
                    *([node.args.kwarg] if node.args.kwarg else []),
                ):
                    self.assertIsNone(arg.annotation, f"Param annotation in runtime function {node.name}")

    def test_allowlist_comes_from_adapter_and_excludes_window_and_unlisted_commands(self) -> None:
        manifest = json.loads((gen.DEFAULT_OUTPUT_DIR / "manifest.json").read_text(encoding="utf-8"))
        self.assertCountEqual(manifest["runtime"]["commands"], self.allowlist)
        self.assertIn("pcb.set_property", self.allowlist)
        self.assertIn("schematic.inspect_sheet", self.allowlist)
        self.assertIn("project.rename", self.allowlist)
        self.assertIn("schematic.place_symbol", self.allowlist)
        self.assertIn("annotate.preview", self.allowlist)
        self.assertIn("annotate.apply", self.allowlist)

        ns = _load_runtime_module(self.runtime_py, lambda cmd, args: {})
        self.assertEqual(list(ns["COMMANDS"]), sorted(self.allowlist))

        # Window namespaces and non-allowlisted project commands must be absent.
        for forbidden_ns in ("app", "edit", "library", "plugin"):
            self.assertNotIn(forbidden_ns, ns["__all__"])
            self.assertNotIn(f"\n{forbidden_ns}:", self.stub_pyi)
        for forbidden_cmd in ("app.quit", "pcb.add_via", "edit.undo", "project.new", "plugin.run"):
            self.assertNotIn(forbidden_cmd, self.runtime_py)
            self.assertNotIn(forbidden_cmd, self.stub_pyi)

        # Reject window or unknown command ids if ever added to an allowlist.
        window_id = next(iter(self.contracts["window_commands"]))
        with self.assertRaisesRegex(ValueError, "window command"):
            gen.select_commands(self.contracts, [window_id])
        with self.assertRaisesRegex(ValueError, "missing from command-contracts.json"):
            gen.select_commands(self.contracts, ["nonexistent.command"])

    def test_allowlist_parser_resolves_literals_paths_reexports_and_rejects_errors(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp)
            (src / "lib.rs").write_text('pub const ROOT_CMD: &str = "root.ping";\n', encoding="utf-8")
            (src / "sub").mkdir()
            (src / "sub" / "inner.rs").write_text('pub const DEEP: &str = "sub.deep";\n', encoding="utf-8")
            (src / "sub.rs").write_text(
                'mod inner;\npub use inner::DEEP;\npub const DIRECT: &str = "sub.direct";\n',
                encoding="utf-8",
            )
            host_rs = src / "plugin_host.rs"
            host_rs.write_text(
                "\n".join(
                    [
                        "// pub const COMMANDS: &[&str] = &[\"ignored.comment\"];",
                        "/* nested /* comment */ pub const COMMANDS: &[&str] = &[]; */",
                        "const QUOTE: char = '\"';",
                        'const SUMMARY: &str = "See this; use pcb.set_zone instead.";',
                        "use crate::{ROOT_CMD, sub};",
                        'pub const COMMANDS: &[&str] = &[ROOT_CMD, "lit.cmd", sub::DIRECT, sub::DEEP];',
                    ]
                )
                + "\n",
                encoding="utf-8",
            )
            self.assertEqual(
                gen.load_plugin_allowlist(host_rs),
                ["root.ping", "lit.cmd", "sub.direct", "sub.deep"],
            )

            # Duplicate command id rejected.
            host_rs.write_text('pub const COMMANDS: &[&str] = &["a.b", "a.b"];\n', encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "Duplicate"):
                gen.load_plugin_allowlist(host_rs)

            # Unresolvable constant rejected.
            host_rs.write_text("pub const COMMANDS: &[&str] = &[MISSING_CONST];\n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "Could not resolve"):
                gen.load_plugin_allowlist(host_rs)

    def test_runtime_dispatch_and_refusals_before_run(self) -> None:
        calls: list[tuple[str, dict]] = []

        def fake_run(command: str, args: dict):
            calls.append((command, args))
            return {"ok": True, "command": command, "args": args}

        ns = _load_runtime_module(self.runtime_py, fake_run)
        project = ns["project"]
        schematic = ns["schematic"]
        annotate = ns["annotate"]

        # Valid calls forward directly to run(name, args).
        reply = schematic.inspect_sheet()
        self.assertEqual(calls[-1], ("schematic.inspect_sheet", {}))
        self.assertEqual(reply["command"], "schematic.inspect_sheet")

        project.rename(name="Board A")
        self.assertEqual(calls[-1], ("project.rename", {"name": "Board A"}))

        schematic.place_symbol(definition="resistor", x_nm=10, y_nm=20, expected_revision=3, rotation=90)
        self.assertEqual(
            calls[-1],
            (
                "schematic.place_symbol",
                {"definition": "resistor", "x_nm": 10, "y_nm": 20, "expected_revision": 3, "rotation": 90},
            ),
        )

        annotate.preview(sheet="00000000-0000-0000-0000-000000000000")
        self.assertEqual(calls[-1], ("annotate.preview", {"sheet": "00000000-0000-0000-0000-000000000000"}))

        annotate.apply(token="tok-1")
        self.assertEqual(calls[-1], ("annotate.apply", {"token": "tok-1"}))

        args = dict(expected_revision=3, ids=["track"], property="locked", value=False)
        ns["pcb"].set_property(**args)
        self.assertEqual(calls[-1], ("pcb.set_property", args))
        self.assertEqual(len(calls), 6)

        # Every refusal below must happen BEFORE run() is called.
        calls.clear()

        with self.assertRaises(TypeError) as ctx:
            project.rename()
        self.assertEqual(calls, [])
        self.assertIn("missing required", str(ctx.exception))
        self.assertIn("name", str(ctx.exception))

        with self.assertRaises(TypeError) as ctx:
            schematic.place_symbol(definition="resistor", x_nm=0)
        self.assertEqual(calls, [])
        msg = str(ctx.exception)
        self.assertIn("expected_revision", msg)
        self.assertIn("y_nm", msg)

        with self.assertRaises(TypeError) as ctx:
            project.rename(name="Board A", extra_arg=42)
        self.assertEqual(calls, [])
        msg = str(ctx.exception)
        self.assertIn("unknown", msg)
        self.assertIn("extra_arg", msg)
        self.assertIn("name", msg)

        with self.assertRaises(TypeError) as ctx:
            schematic.inspect_sheet(bogus=True)
        self.assertEqual(calls, [])
        msg = str(ctx.exception)
        self.assertIn("bogus", msg)
        for expected_param in ("bounds", "expected_revision", "kinds", "limit", "max_bytes", "offset", "sheet"):
            self.assertIn(expected_param, msg)

        with self.assertRaisesRegex(TypeError, "unknown.*self.*name"):
            project.rename(name="Board A", self=1)
        self.assertEqual(calls, [])

        with self.assertRaises(TypeError) as ctx:
            project.rename("Board A")
        self.assertEqual(calls, [])
        self.assertIn("positional", str(ctx.exception))
        self.assertIn("name", str(ctx.exception))

    def test_keyword_parameter_escaping_and_contract_names(self) -> None:
        all_py, _ = gen.generate_bindings(self.contracts, None)
        calls: list[tuple[str, dict]] = []

        def fake_run(command: str, args: dict):
            calls.append((command, args))
            return {"ok": True}

        ns = _load_runtime_module(all_py, fake_run)
        # `net_classes.remove` has Python keyword parameter `class` -> escaped to `class_`.
        ns["net_classes"].remove(class_="power", expected_revision=1)
        self.assertEqual(calls[-1], ("net_classes.remove", {"class": "power", "expected_revision": 1}))

        calls.clear()
        with self.assertRaises(TypeError) as ctx:
            ns["net_classes"].remove(expected_revision=1)
        self.assertEqual(calls, [])
        self.assertIn("class", str(ctx.exception))
        self.assertIn("class_=", str(ctx.exception))

        with self.assertRaises(TypeError) as ctx:
            ns["net_classes"].remove(bogus=1)
        self.assertEqual(calls, [])
        self.assertIn("class (pass as class_=)", str(ctx.exception))

        # `pcb.tune_track_length` has Python keyword parameter `from` -> escaped to `from_`.
        with self.assertRaises(TypeError) as ctx:
            ns["pcb"].tune_track_length(bogus=1)
        self.assertEqual(calls, [])
        self.assertIn("from (pass as from_=)", str(ctx.exception))

    def test_stub_syntax_and_schema_type_mapping(self) -> None:
        ast.parse(self.stub_pyi)
        stub_ns: dict = {}
        exec(compile(self.stub_pyi, "pcbcraft_commands.pyi", "exec"), stub_ns)
        self.assertIn("AnnotatePreviewOptions", stub_ns)
        self.assertIn("SchematicInspectSheetBounds", stub_ns)
        self.assertIn("Literal[0, 90, 180, 270]", self.stub_pyi)
        self.assertIn("NotRequired[", self.stub_pyi)

        # Synthetic schema covering nullable, const, enum, oneOf, $ref, prefixItems, and non-identifier keys.
        synthetic = {
            "command_api_version": 9,
            "commands": {
                "demo.complex": {
                    "params": {
                        "$defs": {"id/v1": {"type": ["string", "null"]}},
                        "type": "object",
                        "additionalProperties": False,
                        "required": ["id", "choice"],
                        "properties": {
                            "id": {"$ref": "#/$defs/id~1v1"},
                            "choice": {
                                "oneOf": [
                                    {"const": "auto"},
                                    {
                                        "type": "object",
                                        "required": ["from", "a.b"],
                                        "properties": {
                                            "from": {"type": "string"},
                                            "a.b": {"type": "number"},
                                        },
                                    },
                                ]
                            },
                            "pair": {
                                "type": "array",
                                "minItems": 2,
                                "maxItems": 2,
                                "prefixItems": [{"type": "integer"}, {"type": "boolean"}],
                            },
                            "tags": {"enum": ["x", 1, True, None]},
                        },
                    }
                }
            },
            "window_commands": {},
        }
        py_src, pyi_src = gen.generate_bindings(synthetic, ["demo.complex"])
        ast.parse(py_src)
        ast.parse(pyi_src)
        exec(compile(pyi_src, "synthetic.pyi", "exec"), {})
        self.assertIn("str | None", pyi_src)
        self.assertIn("Literal['auto']", pyi_src)
        self.assertIn('TypedDict("DemoComplexChoiceOption2"', pyi_src)
        self.assertIn("'from': str", pyi_src)
        self.assertIn("'a.b': float", pyi_src)
        self.assertIn("tuple[int, bool]", pyi_src)
        self.assertIn("Literal['x', 1, True] | None", pyi_src)

    def test_all_commands_coverage_mode_parses_and_compiles(self) -> None:
        all_py, all_pyi = gen.generate_bindings(self.contracts, None)
        py_tree = ast.parse(all_py)
        imports = [n for n in ast.walk(py_tree) if isinstance(n, (ast.Import, ast.ImportFrom))]
        self.assertEqual(imports, [])
        compile(all_py, "all_commands.py", "exec")
        ast.parse(all_pyi)
        exec(compile(all_pyi, "all_commands.pyi", "exec"), {})

        ns = _load_runtime_module(all_py, lambda cmd, args: {})
        self.assertEqual(list(ns["COMMANDS"]), sorted(self.contracts["commands"]))
        for win_id in self.contracts["window_commands"]:
            self.assertNotIn(win_id, ns["COMMANDS"])


if __name__ == "__main__":
    unittest.main()
