"""Generate pure-Python plugin command wrappers and .pyi stubs from command-contracts.json."""

from __future__ import annotations

import argparse
import difflib
import json
import keyword
from pathlib import Path
import re
import sys
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_CONTRACTS = ROOT / "docs" / "schemas" / "command-contracts.json"
DEFAULT_PLUGIN_HOST = ROOT / "crates" / "engine" / "src" / "plugin_host.rs"
DEFAULT_OUTPUT_DIR = ROOT / "plugins" / "python"
MODULE_NAME = "pcbcraft_commands"
REGENERATE_CMD = "python -B scripts/generate_python_command_bindings.py --write"

# Attributes on TypedDict subclasses that cannot safely be used as class-syntax field names.
TYPED_DICT_RESERVED = frozenset(
    {
        "clear",
        "copy",
        "fromkeys",
        "get",
        "items",
        "keys",
        "pop",
        "popitem",
        "setdefault",
        "update",
        "values",
    }
)


def distinct_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    """Reject duplicate JSON object keys when loading a contract snapshot."""
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"Duplicate JSON key: {key!r}")
        result[key] = value
    return result


# ---------------------------------------------------------------------------
# Rust allowlist reader (single source of truth: crates/engine/src/plugin_host.rs)
# ---------------------------------------------------------------------------


def _strip_rust_comments(source: str) -> str:
    """Replace Rust line and nested block comments with spaces while keeping string literals."""
    out: list[str] = []
    i = 0
    n = len(source)
    while i < n:
        ch = source[i]
        # Raw string literal: r"...", r#"..."#, br#"..."#
        if ch in ("r", "b") and (
            (ch == "r" and (i == 0 or not (source[i - 1].isalnum() or source[i - 1] == "_")))
            or (
                ch == "b"
                and i + 1 < n
                and source[i + 1] == "r"
                and (i == 0 or not (source[i - 1].isalnum() or source[i - 1] == "_"))
            )
        ):
            start = i
            j = i + (2 if ch == "b" else 1)
            hashes = 0
            while j < n and source[j] == "#":
                hashes += 1
                j += 1
            if j < n and source[j] == '"':
                j += 1
                end_marker = '"' + ("#" * hashes)
                end = source.find(end_marker, j)
                if end == -1:
                    out.append(source[start:])
                    break
                end += len(end_marker)
                out.append(source[start:end])
                i = end
                continue
        # Char literal (e.g. '"', '\'', '\\', 'x'); avoid confusing lifetimes ('a, 'static).
        if ch == "'" and i + 2 < n:
            if source[i + 1] == "\\":
                j = i + 2
                while j < n and source[j] != "'" and source[j] != "\n":
                    j += 1
                if j < n and source[j] == "'":
                    out.append(source[i : j + 1])
                    i = j + 1
                    continue
            elif source[i + 1] != "'" and source[i + 1] != "\n" and source[i + 2] == "'":
                out.append(source[i : i + 3])
                i += 3
                continue
        # Normal string literal
        if ch == '"':
            start = i
            i += 1
            while i < n:
                if source[i] == "\\":
                    i += 2
                    continue
                if source[i] == '"':
                    i += 1
                    break
                i += 1
            out.append(source[start:i])
            continue
        # Line comment
        if ch == "/" and i + 1 < n and source[i + 1] == "/":
            i += 2
            while i < n and source[i] != "\n":
                i += 1
            continue
        # Block comment (nestable in Rust)
        if ch == "/" and i + 1 < n and source[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if source[i] == "/" and i + 1 < n and source[i + 1] == "*":
                    depth += 1
                    i += 2
                elif source[i] == "*" and i + 1 < n and source[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    if source[i] == "\n":
                        out.append("\n")
                    i += 1
            out.append(" ")
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def _decode_rust_string(token: str) -> str | None:
    """Decode a Rust string or raw string literal, or return None if not a string literal."""
    token = token.strip()
    if token.startswith('"') and token.endswith('"') and len(token) >= 2:
        inner = token[1:-1]
        # Reject unescaped inner quotes that would indicate multiple tokens.
        result: list[str] = []
        i = 0
        while i < len(inner):
            ch = inner[i]
            if ch == "\\":
                if i + 1 >= len(inner):
                    raise ValueError(f"Unterminated escape in Rust string literal: {token!r}")
                nxt = inner[i + 1]
                escapes = {"n": "\n", "r": "\r", "t": "\t", "\\": "\\", '"': '"', "'": "'", "0": "\0"}
                if nxt in escapes:
                    result.append(escapes[nxt])
                    i += 2
                    continue
                raise ValueError(f"Unsupported escape sequence \\{nxt} in Rust string literal: {token!r}")
            if ch == '"':
                return None
            result.append(ch)
            i += 1
        return "".join(result)
    raw = re.fullmatch(r'r(#*)"(.*)"\1', token, re.DOTALL)
    if raw:
        return raw.group(2)
    return None


def _split_top_level(text: str, sep: str = ",") -> list[str]:
    """Split text by sep outside braces, brackets, parens, and string literals."""
    parts: list[str] = []
    buf: list[str] = []
    depth = 0
    in_str = False
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if in_str:
            buf.append(ch)
            if ch == "\\" and i + 1 < n:
                buf.append(text[i + 1])
                i += 2
                continue
            if ch == '"':
                in_str = False
            i += 1
            continue
        if ch == '"':
            in_str = True
            buf.append(ch)
        elif ch in "{([":
            depth += 1
            buf.append(ch)
        elif ch in "})]":
            depth -= 1
            buf.append(ch)
        elif ch == sep and depth == 0:
            item = "".join(buf).strip()
            if item:
                parts.append(item)
            buf = []
        else:
            buf.append(ch)
        i += 1
    tail = "".join(buf).strip()
    if tail:
        parts.append(tail)
    return parts


def _expand_use_tree(tree: str, prefix: tuple[str, ...] = ()) -> list[tuple[str, tuple[str, ...]]]:
    """Expand a Rust `use` tree into (local_alias, path_segments) pairs."""
    tree = tree.strip()
    if not tree:
        return []
    brace_idx = tree.find("{")
    if brace_idx != -1:
        head = tree[:brace_idx].strip()
        if not tree.endswith("}"):
            raise ValueError(f"Malformed Rust use tree: {tree!r}")
        inner = tree[brace_idx + 1 : -1]
        base = prefix + tuple(seg.strip() for seg in head.rstrip(":").split("::") if seg.strip())
        results: list[tuple[str, tuple[str, ...]]] = []
        for branch in _split_top_level(inner, ","):
            results.extend(_expand_use_tree(branch, base))
        return results
    as_match = re.match(r"^(.*?)\s+as\s+([A-Za-z_][A-Za-z0-9_]*)$", tree)
    if as_match:
        path_part, alias = as_match.group(1).strip(), as_match.group(2).strip()
    else:
        path_part, alias = tree, None
    segs = tuple(seg.strip() for seg in path_part.split("::") if seg.strip())
    if segs == ("self",):
        full = prefix
    else:
        full = prefix + segs
    if not full or full[-1] == "*":
        return []
    local = alias or full[-1]
    return [(local, full)]


def _parse_rust_uses(clean_source: str) -> dict[str, tuple[str, ...]]:
    """Collect `use` and `pub use` imports from a comment-stripped Rust source file."""
    imports: dict[str, tuple[str, ...]] = {}
    for match in re.finditer(r"(?:^|[;\n}])\s*(?:pub(?:\([^)]*\))?\s+)?use\s+([^;]+);", clean_source):
        for local, path in _expand_use_tree(match.group(1)):
            imports[local] = path
    return imports


def _module_file_for_path(crate_src: Path, module_path: tuple[str, ...]) -> Path:
    """Resolve a crate-relative module path tuple to its Rust source file."""
    if not module_path:
        return crate_src / "lib.rs"
    candidate = crate_src.joinpath(*module_path[:-1], f"{module_path[-1]}.rs")
    if candidate.is_file():
        return candidate
    mod_rs = crate_src.joinpath(*module_path, "mod.rs")
    if mod_rs.is_file():
        return mod_rs
    raise FileNotFoundError(f"Cannot find Rust module file for crate::{'::'.join(module_path)} under {crate_src}")


def _resolve_rust_str_const(
    crate_src: Path,
    current_module: tuple[str, ...],
    path_expr: str,
    visited: set[tuple[tuple[str, ...], str]] | None = None,
) -> str:
    """Resolve a Rust `&str` constant path relative to `current_module` inside `crate_src`."""
    if visited is None:
        visited = set()
    literal = _decode_rust_string(path_expr)
    if literal is not None:
        return literal

    segs = tuple(s.strip() for s in path_expr.strip().split("::") if s.strip())
    if not segs:
        raise ValueError(f"Empty Rust constant expression: {path_expr!r}")

    visit_key = (current_module, "::".join(segs))
    if visit_key in visited:
        raise ValueError(f"Cyclic Rust constant reference: {visit_key}")
    visited.add(visit_key)

    mod_file = _module_file_for_path(crate_src, current_module)
    clean = _strip_rust_comments(mod_file.read_text(encoding="utf-8"))
    uses = _parse_rust_uses(clean)

    # Normalize leading crate:: / super:: / self:: or imported first segment.
    if segs[0] == "crate":
        target_mod = segs[1:-1]
        const_name = segs[-1]
    elif segs[0] == "self":
        target_mod = current_module + segs[1:-1]
        const_name = segs[-1]
    elif segs[0] == "super":
        up = 0
        while up < len(segs) and segs[up] == "super":
            up += 1
        if up > len(current_module):
            raise ValueError(f"Path {path_expr!r} walks above crate root from {current_module}")
        base = current_module[:-up] if up else current_module
        target_mod = base + segs[up:-1]
        const_name = segs[-1]
    elif segs[0] in uses:
        imported = uses[segs[0]]
        expanded = imported + segs[1:]
        if expanded[0] == "crate":
            target_mod = expanded[1:-1]
            const_name = expanded[-1]
        elif expanded[0] == "self":
            target_mod = current_module + expanded[1:-1]
            const_name = expanded[-1]
        elif expanded[0] == "super":
            return _resolve_rust_str_const(crate_src, current_module, "::".join(expanded), visited)
        else:
            # Relative module re-export, e.g. `pub use apply::APPLY;` inside `annotation.rs`.
            target_mod = current_module + expanded[:-1]
            const_name = expanded[-1]
    elif len(segs) == 1:
        target_mod = current_module
        const_name = segs[0]
    else:
        target_mod = current_module + segs[:-1]
        const_name = segs[-1]

    target_file = _module_file_for_path(crate_src, target_mod)
    target_clean = _strip_rust_comments(target_file.read_text(encoding="utf-8"))

    # Direct `const NAME: &str = "...";` definition in target_file.
    const_pattern = re.compile(
        rf"(?:^|[;\n{{}}])\s*(?:pub(?:\([^)]*\))?\s+)?const\s+{re.escape(const_name)}\s*:\s*&(?:'static\s+)?str\s*=\s*([^;]+);"
    )
    match = const_pattern.search(target_clean)
    if match:
        value = _decode_rust_string(match.group(1))
        if value is not None:
            return value
        return _resolve_rust_str_const(crate_src, target_mod, match.group(1).strip(), visited)

    # Re-exported via `pub use ...` inside target_file.
    target_uses = _parse_rust_uses(target_clean)
    if const_name in target_uses:
        reexported = target_uses[const_name]
        return _resolve_rust_str_const(crate_src, target_mod, "::".join(reexported), visited)

    raise ValueError(
        f"Could not resolve Rust &str constant {path_expr!r} "
        f"(looked for {const_name!r} in {target_file})"
    )


def load_plugin_allowlist(plugin_host_rs: Path) -> list[str]:
    """Read `pub const COMMANDS: &[&str]` directly from the plugin host adapter."""
    clean = _strip_rust_comments(plugin_host_rs.read_text(encoding="utf-8"))
    match = re.search(
        r"(?:^|[;\n}])\s*(?:pub(?:\([^)]*\))?\s+)?const\s+COMMANDS\s*:\s*&\s*\[\s*&(?:'static\s+)?str\s*\]\s*=\s*&\s*\[(.*?)\]\s*;",
        clean,
        re.DOTALL,
    )
    if not match:
        raise ValueError(f"Could not find `const COMMANDS: &[&str]` in {plugin_host_rs}")

    crate_src = plugin_host_rs.parent
    current_module = (plugin_host_rs.stem,) if plugin_host_rs.stem != "lib" else ()
    raw_items = _split_top_level(match.group(1), ",")
    if not raw_items:
        raise ValueError(f"Empty `COMMANDS` allowlist in {plugin_host_rs}")

    resolved: list[str] = []
    seen: set[str] = set()
    for item in raw_items:
        command_id = _resolve_rust_str_const(crate_src, current_module, item)
        if command_id in seen:
            raise ValueError(f"Duplicate command id {command_id!r} in {plugin_host_rs}")
        seen.add(command_id)
        resolved.append(command_id)
    return resolved


# ---------------------------------------------------------------------------
# Identifier helpers
# ---------------------------------------------------------------------------


def python_param_name(contract_name: str) -> str:
    """Escape a contract parameter name if it is a Python keyword or `self`."""
    if not contract_name.isidentifier():
        raise ValueError(f"Command parameter name {contract_name!r} is not a valid Python identifier")
    if keyword.iskeyword(contract_name) or keyword.issoftkeyword(contract_name) or contract_name == "self":
        return f"{contract_name}_"
    return contract_name


def pascal_case(text: str) -> str:
    """Convert snake/dotted/kebab identifiers into deterministic PascalCase."""
    parts = [part for part in re.split(r"[^A-Za-z0-9]+", text) if part]
    if not parts:
        return "Value"
    rendered = "".join(part[:1].upper() + part[1:] for part in parts)
    if rendered[0].isdigit():
        rendered = f"T{rendered}"
    return rendered


def is_clean_typed_dict_key(name: str) -> bool:
    """True if `name` can be written as a class-syntax TypedDict attribute."""
    return (
        name.isidentifier()
        and not keyword.iskeyword(name)
        and not keyword.issoftkeyword(name)
        and name not in TYPED_DICT_RESERVED
        and not name.startswith("__")
    )


# ---------------------------------------------------------------------------
# JSON Schema resolution & Python type-stub rendering
# ---------------------------------------------------------------------------


def resolve_json_pointer(doc: Any, pointer: str) -> Any:
    """Resolve a local JSON Pointer (`#` or `#/...`) inside a schema document."""
    if pointer == "#":
        return doc
    if not pointer.startswith("#/"):
        raise ValueError(f"Unsupported $ref pointer: {pointer!r}")
    node = doc
    for raw_seg in pointer[2:].split("/"):
        seg = raw_seg.replace("~1", "/").replace("~0", "~")
        if isinstance(node, dict) and seg in node:
            node = node[seg]
        elif isinstance(node, list) and seg.isdigit() and int(seg) < len(node):
            node = node[int(seg)]
        else:
            raise KeyError(f"Unresolvable $ref pointer {pointer!r} at segment {seg!r}")
    return node


def dedupe_union(parts: list[str]) -> str:
    """Combine union members in deterministic order without duplicates."""
    flat: list[str] = []
    for part in parts:
        if part not in flat:
            flat.append(part)
    if not flat:
        return "Any"
    if "Any" in flat:
        return "Any"
    # Keep None last for idiomatic PEP 604 `T | None` rendering.
    non_none = [p for p in flat if p != "None"]
    if len(non_none) < len(flat):
        non_none.append("None")
    return " | ".join(non_none)


def _merge_object_schemas(base: dict[str, Any], branch: dict[str, Any]) -> dict[str, Any]:
    """Merge an enclosing object schema's properties/required into an object branch."""
    merged: dict[str, Any] = {}
    base_props = base.get("properties")
    branch_props = branch.get("properties")
    if isinstance(base_props, dict) or isinstance(branch_props, dict):
        props = dict(base_props) if isinstance(base_props, dict) else {}
        if isinstance(branch_props, dict):
            props.update(branch_props)
        merged["properties"] = props
    req: list[str] = []
    for source in (base.get("required", []), branch.get("required", [])):
        for name in source:
            if name not in req:
                req.append(name)
    if req:
        merged["required"] = req
    if "additionalProperties" in branch:
        merged["additionalProperties"] = branch["additionalProperties"]
    elif "additionalProperties" in base:
        merged["additionalProperties"] = base["additionalProperties"]
    merged["type"] = "object"
    return merged


def collect_top_level_params(params_schema: dict[str, Any]) -> tuple[dict[str, Any], set[str], bool]:
    """Collect top-level parameter schemas, unconditionally required names, and allow_extra flag."""
    if not isinstance(params_schema, dict):
        raise ValueError(f"Command params schema must be an object, got {params_schema!r}")

    props: dict[str, Any] = {}
    if isinstance(params_schema.get("properties"), dict):
        props.update(params_schema["properties"])

    # Merge any properties introduced only inside top-level combinators/conditionals.
    def absorb_branch_props(node: Any) -> None:
        if not isinstance(node, dict):
            return
        if isinstance(node.get("properties"), dict):
            for key, sub in node["properties"].items():
                props.setdefault(key, sub)
        for comb in ("allOf", "oneOf", "anyOf"):
            for branch in node.get(comb, []):
                absorb_branch_props(branch)
        for cond in ("then", "else"):
            absorb_branch_props(node.get(cond))

    absorb_branch_props(params_schema)

    required: set[str] = set(params_schema.get("required", []))
    for branch in params_schema.get("allOf", []):
        if isinstance(branch, dict) and "if" not in branch and "not" not in branch:
            required.update(branch.get("required", []))
    for comb in ("oneOf", "anyOf"):
        branches = params_schema.get(comb)
        if isinstance(branches, list) and branches and all(isinstance(b, dict) for b in branches):
            common = set.intersection(*(set(b.get("required", [])) for b in branches))
            required.update(common)

    # Ensure any required key without an explicit property definition is still accepted.
    for key in sorted(required):
        props.setdefault(key, True)

    allow_extra = params_schema.get("additionalProperties", True) is not False
    return props, required, allow_extra


class StubTypeBuilder:
    """Deterministic JSON Schema -> Python `.pyi` type expression & TypedDict builder."""

    def __init__(self, contracts: dict[str, Any]) -> None:
        self.contracts = contracts
        self.definitions: list[tuple[str, str]] = []
        self._used_names: set[str] = set()
        self._ref_names: dict[tuple[int, str], str] = {}
        self.needs_any = True
        self.needs_literal = False
        self.needs_not_required = False
        self.needs_type_alias = False
        self.needs_typed_dict = False

    def _alloc_name(self, preferred: str) -> str:
        name = preferred
        if keyword.iskeyword(name) or keyword.issoftkeyword(name) or not name.isidentifier():
            name = f"T{name}"
        if name not in self._used_names:
            self._used_names.add(name)
            return name
        idx = 2
        while f"{name}{idx}" in self._used_names:
            idx += 1
        chosen = f"{name}{idx}"
        self._used_names.add(chosen)
        return chosen

    def _render_literal_values(self, values: list[Any]) -> str:
        """Render JSON const/enum values as PEP 586 Literal[...] / None / fallback unions."""
        literal_items: list[str] = []
        extra_types: list[str] = []
        for value in values:
            if value is None:
                extra_types.append("None")
            elif isinstance(value, bool):
                literal_items.append("True" if value else "False")
            elif isinstance(value, int):
                literal_items.append(repr(value))
            elif isinstance(value, str):
                literal_items.append(repr(value))
            elif isinstance(value, float):
                # PEP 586 Literal does not allow float values.
                extra_types.append("float")
            elif isinstance(value, list):
                extra_types.append("list[Any]")
            elif isinstance(value, dict):
                extra_types.append("dict[str, Any]")
            else:
                extra_types.append("Any")
        parts: list[str] = []
        if literal_items:
            deduped = list(dict.fromkeys(literal_items))
            self.needs_literal = True
            parts.append(f"Literal[{', '.join(deduped)}]")
        parts.extend(extra_types)
        return dedupe_union(parts)

    def _emit_typed_dict(
        self,
        hint: str,
        props: dict[str, Any],
        required: set[str],
        root: dict[str, Any],
    ) -> str:
        self.needs_typed_dict = True
        name = self._alloc_name(hint)
        all_keys = sorted(set(props.keys()) | required)
        rendered_fields: list[tuple[str, str, bool]] = []
        for key in all_keys:
            sub = props.get(key, True)
            field_type = self.render(sub, root, f"{name}{pascal_case(key)}")
            is_req = key in required
            if not is_req:
                self.needs_not_required = True
                field_type = f"NotRequired[{field_type}]"
            rendered_fields.append((key, field_type, is_req))

        if all_keys and all(is_clean_typed_dict_key(k) for k in all_keys):
            lines = [f"class {name}(TypedDict):"]
            for key, field_type, _ in rendered_fields:
                lines.append(f"    {key}: {field_type}")
            body = "\n".join(lines)
        elif not all_keys:
            body = f"class {name}(TypedDict):\n    pass"
        else:
            lines = [f'{name} = TypedDict("{name}", {{']
            for key, field_type, _ in rendered_fields:
                lines.append(f"    {key!r}: {field_type},")
            lines.append("})")
            body = "\n".join(lines)

        self.definitions.append((name, body))
        return name

    def _render_object(self, schema: dict[str, Any], root: dict[str, Any], hint: str) -> str:
        props: dict[str, Any] = {}
        if isinstance(schema.get("properties"), dict):
            props.update(schema["properties"])
        required: set[str] = set(schema.get("required", []))
        for branch in schema.get("allOf", []):
            if isinstance(branch, dict) and "if" not in branch and "not" not in branch:
                if isinstance(branch.get("properties"), dict):
                    for k, v in branch["properties"].items():
                        props.setdefault(k, v)
                required.update(branch.get("required", []))
        for cond in ("then", "else"):
            sub = schema.get(cond)
            if isinstance(sub, dict) and isinstance(sub.get("properties"), dict):
                for k, v in sub["properties"].items():
                    props.setdefault(k, v)

        additional = schema.get("additionalProperties", True)
        if not props and not required:
            if isinstance(additional, dict):
                val_type = self.render(additional, root, f"{hint}Value")
                return f"dict[str, {val_type}]"
            return "dict[str, Any]"

        return self._emit_typed_dict(hint, props, required, root)

    def _render_combinator(
        self,
        schema: dict[str, Any],
        branches: list[Any],
        root: dict[str, Any],
        hint: str,
    ) -> str:
        has_base_object = isinstance(schema.get("properties"), dict) or "required" in schema
        parts: list[str] = []
        for idx, branch in enumerate(branches):
            branch_hint = f"{hint}Option{idx + 1}"
            if isinstance(branch, dict) and has_base_object and (
                branch.get("type") in (None, "object")
                or "properties" in branch
                or "required" in branch
            ):
                merged = _merge_object_schemas(schema, branch)
                parts.append(self._render_object(merged, root, branch_hint))
            else:
                parts.append(self.render(branch, root, branch_hint))
        return dedupe_union(parts)

    def render(self, schema: Any, root: dict[str, Any], hint: str) -> str:
        """Render any JSON Schema node into a Python `.pyi` type annotation string."""
        if isinstance(schema, bool):
            return "Any"
        if not isinstance(schema, dict):
            raise ValueError(f"Expected schema object or bool, got {schema!r}")

        if "$ref" in schema:
            pointer = schema["$ref"]
            try:
                target = resolve_json_pointer(root, pointer)
                ref_root = root
            except KeyError:
                target = resolve_json_pointer(self.contracts, pointer)
                ref_root = self.contracts
            key = (id(ref_root), pointer)
            if key not in self._ref_names:
                alias = self._alloc_name(pascal_case(pointer.rsplit("/", 1)[-1] or "Ref"))
                self._ref_names[key] = alias
                rendered = self.render(target, ref_root, alias)
                if rendered != alias:
                    self.needs_type_alias = True
                    self.definitions.append((alias, f"{alias}: TypeAlias = {rendered}"))
            return self._ref_names[key]

        if "const" in schema:
            return self._render_literal_values([schema["const"]])

        if "enum" in schema and isinstance(schema["enum"], list):
            return self._render_literal_values(schema["enum"])

        for comb in ("oneOf", "anyOf"):
            if comb in schema and isinstance(schema[comb], list):
                return self._render_combinator(schema, schema[comb], root, hint)

        kind = schema.get("type")
        if isinstance(kind, list):
            parts = [self.render({**schema, "type": sub_kind}, root, hint) for sub_kind in kind]
            return dedupe_union(parts)

        if kind == "string":
            return "str"
        if kind == "integer":
            return "int"
        if kind == "number":
            return "float"
        if kind == "boolean":
            return "bool"
        if kind == "null":
            return "None"
        if kind == "array" or "items" in schema or "prefixItems" in schema:
            prefix_items = schema.get("prefixItems")
            if isinstance(prefix_items, list) and prefix_items:
                item_types = [
                    self.render(item, root, f"{hint}Item{idx + 1}")
                    for idx, item in enumerate(prefix_items)
                ]
                extra_items = schema.get("items")
                if extra_items is False or (
                    schema.get("maxItems") == len(prefix_items) and extra_items is None
                ):
                    return f"tuple[{', '.join(item_types)}]"
                return f"list[{dedupe_union(item_types)}]"
            items = schema.get("items", True)
            item_type = self.render(items, root, f"{hint}Item")
            return f"list[{item_type}]"

        has_object_shape = (
            kind == "object"
            or "properties" in schema
            or "required" in schema
            or "additionalProperties" in schema
        )
        if has_object_shape:
            return self._render_object(schema, root, hint)

        if "allOf" in schema and isinstance(schema["allOf"], list):
            dict_branches = [b for b in schema["allOf"] if isinstance(b, dict) and "not" not in b and "if" not in b]
            if dict_branches and all(
                b.get("type") in (None, "object") or "properties" in b or "required" in b
                for b in dict_branches
            ):
                merged: dict[str, Any] = {"type": "object"}
                for branch in dict_branches:
                    merged = _merge_object_schemas(merged, branch)
                return self._render_object(merged, root, hint)
            if len(dict_branches) == 1:
                return self.render(dict_branches[0], root, hint)

        if kind is not None and not isinstance(kind, str):
            raise ValueError(f"Unsupported schema type: {kind!r}")
        return "Any"


# ---------------------------------------------------------------------------
# Code generation (runtime .py + type stub .pyi)
# ---------------------------------------------------------------------------


def select_commands(
    contracts: dict[str, Any],
    allowlist: list[str] | None,
) -> list[tuple[str, dict[str, Any]]]:
    """Select and validate commands to emit, always excluding window commands."""
    commands = contracts.get("commands")
    windows = contracts.get("window_commands")
    if not isinstance(commands, dict) or not isinstance(windows, dict):
        raise ValueError("command-contracts.json must contain object maps 'commands' and 'window_commands'")
    overlap = set(commands) & set(windows)
    if overlap:
        raise ValueError(f"Commands appear in both 'commands' and 'window_commands': {sorted(overlap)}")

    if allowlist is None:
        selected_ids = sorted(commands)
    else:
        selected_ids = sorted(allowlist)

    selected: list[tuple[str, dict[str, Any]]] = []
    for cid in selected_ids:
        if cid in windows:
            raise ValueError(f"Allowlisted command {cid!r} is a window command and cannot be exposed to plugins")
        if cid not in commands:
            raise ValueError(f"Allowlisted command {cid!r} is missing from command-contracts.json")
        entry = commands[cid]
        if entry.get("scope") == "window":
            raise ValueError(f"Allowlisted command {cid!r} has window scope and cannot be exposed to plugins")
        selected.append((cid, entry))
    return selected


def split_command_id(command_id: str) -> tuple[str, str]:
    """Split `<namespace>.<method>` and verify both parts are clean Python identifiers."""
    if "." not in command_id:
        raise ValueError(f"Command id {command_id!r} has no namespace separator '.'")
    namespace, method = command_id.split(".", 1)
    for label, part in (("namespace", namespace), ("method", method)):
        if not part.isidentifier() or keyword.iskeyword(part) or keyword.issoftkeyword(part):
            raise ValueError(f"Command {command_id!r} has unsupported Python {label} identifier {part!r}")
    return namespace, method


def generate_bindings(
    contracts: dict[str, Any],
    allowlist: list[str] | None,
    *,
    allowlist_source: str = "crates/engine/src/plugin_host.rs (COMMANDS)",
) -> tuple[str, str]:
    """Generate `(runtime_py, stub_pyi)` deterministically from contracts and allowlist."""
    api_version = contracts["command_api_version"]
    selected = select_commands(contracts, allowlist)

    # Group commands by namespace in deterministic sorted order.
    by_namespace: dict[str, list[tuple[str, str, dict[str, Any]]]] = {}
    for command_id, entry in selected:
        namespace, method = split_command_id(command_id)
        by_namespace.setdefault(namespace, []).append((command_id, method, entry))

    sorted_namespaces = sorted(by_namespace)
    all_command_ids = [cid for cid, _ in selected]

    # Collect parameter metadata for every command once so .py and .pyi stay in lockstep.
    command_specs: dict[str, tuple[list[tuple[str, str]], list[str], bool, dict[str, Any]]] = {}
    for command_id, entry in selected:
        params_schema = entry["params"]
        props, required_set, allow_extra = collect_top_level_params(params_schema)
        param_pairs: list[tuple[str, str]] = []
        seen_py: set[str] = set()
        for contract_key in sorted(props):
            py_key = python_param_name(contract_key)
            if py_key in seen_py:
                raise ValueError(f"Parameter name collision on {py_key!r} in command {command_id!r}")
            seen_py.add(py_key)
            param_pairs.append((py_key, contract_key))
        required_sorted = sorted(required_set)
        command_specs[command_id] = (param_pairs, required_sorted, allow_extra, props)

    source_note = (
        f"all non-window commands"
        if allowlist is None
        else allowlist_source
    )
    header = [
        f"# Generated from docs/schemas/command-contracts.json (command_api_version {api_version})",
        f"# and {source_note} by scripts/generate_python_command_bindings.py.",
        "# Do not edit.",
    ]

    # --- 1. Pure-Python runtime module (ZERO imports) ---
    py_lines: list[str] = [
        *header,
        "",
        f"COMMANDS = {tuple(all_command_ids)!r}",
        "",
        "",
        "def _expected_text(names):",
        "    if not names:",
        '        return "none"',
        "    parts = []",
        "    for py_name, contract_name in names:",
        "        if py_name == contract_name:",
        "            parts.append(contract_name)",
        "        else:",
        '            parts.append(contract_name + " (pass as " + py_name + "=)")',
        '    return ", ".join(parts)',
        "",
        "",
        "def _call(command, positional, given, names, required, allow_extra=False):",
        "    if positional:",
        "        raise TypeError(",
        '            command + ": positional arguments are not accepted; expected keyword arguments: " + _expected_text(names)',
        "        )",
        "    by_python = {}",
        "    for py_name, contract_name in names:",
        "        by_python[py_name] = contract_name",
        "    unknown = []",
        "    args = {}",
        "    for key in given:",
        "        if key in by_python:",
        "            args[by_python[key]] = given[key]",
        "        elif allow_extra:",
        "            args[key] = given[key]",
        "        else:",
        "            unknown.append(key)",
        "    if unknown:",
        "        unknown.sort()",
        "        raise TypeError(",
        '            command + ": unknown argument(s): " + ", ".join(unknown) + "; expected: " + _expected_text(names)',
        "        )",
        "    missing = []",
        "    for req in required:",
        "        if req not in args:",
        "            missing.append(req)",
        "    if missing:",
        "        raise TypeError(",
        '            command + ": missing required argument(s): " + ", ".join(missing) + "; expected: " + _expected_text(names)',
        "        )",
        "    return run(command, args)",
        "",
        "",
        "class _Namespace:",
        '    __slots__ = ("_name",)',
        "",
        "    def __init__(self, name):",
        "        self._name = name",
        "",
        "    def __repr__(self):",
        '        return "<pcbcraft namespace " + self._name + ">"',
        "",
    ]

    # Parameter metadata tables (deterministic, constant tuples).
    for command_id, _ in selected:
        param_pairs, required_sorted, allow_extra, _ = command_specs[command_id]
        ident = command_id.replace(".", "_")
        py_lines.append(f"_P_{ident} = {tuple(param_pairs)!r}")
        if required_sorted:
            py_lines.append(f"_R_{ident} = {tuple(required_sorted)!r}")

    for namespace in sorted_namespaces:
        py_lines.append("")
        py_lines.append("")
        py_lines.append(f"class _{namespace}(_Namespace):")
        for command_id, method, _ in by_namespace[namespace]:
            _, required_sorted, allow_extra, _ = command_specs[command_id]
            ident = command_id.replace(".", "_")
            req_expr = f"_R_{ident}" if required_sorted else "()"
            extra_arg = ", True" if allow_extra else ""
            py_lines.append(f"    def {method}(self, *positional, **kwargs):")
            py_lines.append(
                f"        return _call({command_id!r}, positional, kwargs, _P_{ident}, {req_expr}{extra_arg})"
            )
            py_lines.append("")
        if py_lines[-1] == "":
            py_lines.pop()

    py_lines.append("")
    py_lines.append("")
    for namespace in sorted_namespaces:
        py_lines.append(f"{namespace} = _{namespace}({namespace!r})")
    py_lines.append("")
    py_lines.append(f"__all__ = {tuple(sorted_namespaces)!r}")
    runtime_py = "\n".join(py_lines) + "\n"

    # --- 2. Type stub (.pyi) ---
    builder = StubTypeBuilder(contracts)
    ns_class_blocks: list[str] = []
    for namespace in sorted_namespaces:
        cls_name = f"_{pascal_case(namespace)}Namespace"
        cls_lines = [f"class {cls_name}:"]
        for command_id, method, entry in by_namespace[namespace]:
            param_pairs, required_sorted, allow_extra, props = command_specs[command_id]
            required_set = set(required_sorted)
            cmd_prefix = pascal_case(command_id)
            req_params: list[str] = []
            opt_params: list[str] = []
            for py_key, contract_key in param_pairs:
                sub_schema = props[contract_key]
                py_type = builder.render(sub_schema, entry["params"], f"{cmd_prefix}{pascal_case(contract_key)}")
                if contract_key in required_set:
                    req_params.append(f"{py_key}: {py_type}")
                else:
                    opt_params.append(f"{py_key}: {py_type} = ...")
            ordered = [*req_params, *opt_params]
            if allow_extra:
                ordered.append("**kwargs: Any")
            if ordered:
                sig = f"def {method}(self, *, {', '.join(ordered)}) -> dict[str, Any]: ..."
            else:
                sig = f"def {method}(self) -> dict[str, Any]: ..."
            cls_lines.append(f"    {sig}")
        ns_class_blocks.append("\n".join(cls_lines))

    typing_imports = ["Any"]
    if builder.needs_literal:
        typing_imports.append("Literal")
    if builder.needs_not_required:
        typing_imports.append("NotRequired")
    if builder.needs_type_alias:
        typing_imports.append("TypeAlias")
    if builder.needs_typed_dict:
        typing_imports.append("TypedDict")

    pyi_lines: list[str] = [
        *header,
        "",
        f"from typing import {', '.join(typing_imports)}",
        "",
        "COMMANDS: tuple[str, ...]",
    ]
    for _, defn in builder.definitions:
        pyi_lines.append("")
        pyi_lines.append(defn)
    for block in ns_class_blocks:
        pyi_lines.append("")
        pyi_lines.append(block)
    pyi_lines.append("")
    for namespace in sorted_namespaces:
        pyi_lines.append(f"{namespace}: _{pascal_case(namespace)}Namespace")
    pyi_lines.append("")
    pyi_lines.append("__all__: tuple[str, ...]")
    stub_pyi = "\n".join(pyi_lines) + "\n"

    return runtime_py, stub_pyi


def _unified_diff(expected: str, actual: str, label: str) -> str:
    return "".join(
        difflib.unified_diff(
            actual.splitlines(keepends=True),
            expected.splitlines(keepends=True),
            fromfile=f"{label} (committed)",
            tofile=f"{label} (generated)",
        )
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true", help="write pcbcraft_commands.py and .pyi")
    mode.add_argument("--check", action="store_true", help="exit non-zero if generated files differ")
    parser.add_argument("--contracts", type=Path, default=DEFAULT_CONTRACTS)
    parser.add_argument("--plugin-host", type=Path, default=DEFAULT_PLUGIN_HOST)
    parser.add_argument("--output-dir", type=Path, default=DEFAULT_OUTPUT_DIR)
    parser.add_argument(
        "--all-commands",
        action="store_true",
        help="emit every non-window command (coverage test mode; ignores plugin allowlist)",
    )
    args = parser.parse_args(argv)

    contracts = json.loads(
        args.contracts.read_text(encoding="utf-8"),
        object_pairs_hook=distinct_object,
    )
    allowlist = None if args.all_commands else load_plugin_allowlist(args.plugin_host)
    runtime_py, stub_pyi = generate_bindings(contracts, allowlist)

    targets = [
        (args.output_dir / f"{MODULE_NAME}.py", runtime_py),
        (args.output_dir / f"{MODULE_NAME}.pyi", stub_pyi),
    ]

    if args.write:
        args.output_dir.mkdir(parents=True, exist_ok=True)
        for path, content in targets:
            path.write_bytes(content.encode("utf-8"))
        return 0

    stale = False
    for path, expected in targets:
        expected_bytes = expected.encode("utf-8")
        if not path.is_file():
            print(f"Missing generated file: {path}; run `{REGENERATE_CMD}`", file=sys.stderr)
            stale = True
            continue
        actual_bytes = path.read_bytes()
        if actual_bytes != expected_bytes:
            stale = True
            actual_text = actual_bytes.decode("utf-8", errors="replace")
            print(f"Stale generated file: {path}; run `{REGENERATE_CMD}`", file=sys.stderr)
            diff = _unified_diff(expected, actual_text, str(path))
            if diff:
                print(diff, file=sys.stderr, end="")
            else:
                print(f"Line-ending or byte mismatch in {path}", file=sys.stderr)
    return 1 if stale else 0


if __name__ == "__main__":
    sys.exit(main())
