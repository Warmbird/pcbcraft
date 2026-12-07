#!/usr/bin/env python3
"""Generate the canonical Starlark/Python `.pyi` typed command interface from `docs/schemas/command-contracts.json`.

Reads both `commands` and `window_commands` from the committed command contract
snapshot and emits one deterministic `.pyi` stub defining namespace objects and
keyword-only command functions matching the script API (Starlark / `starlark`
0.14.x with top-level statements enabled).

Uses Python 3.10+ standard library only.
"""
from __future__ import annotations

import argparse
import ast
from dataclasses import dataclass, field
import difflib
import json
import keyword
import math
from pathlib import Path
import re
import sys
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_INPUT = ROOT / "docs/schemas/command-contracts.json"
DEFAULT_OUTPUT = ROOT / "docs/schemas/pcbcraft_commands.pyi"

# Union of Python hard keywords and Starlark reserved keywords (starlark-rust 0.14).
RESERVED_KEYWORDS: frozenset[str] = frozenset(keyword.kwlist) | frozenset(
    {
        "and",
        "as",
        "assert",
        "async",
        "await",
        "break",
        "class",
        "continue",
        "def",
        "del",
        "elif",
        "else",
        "except",
        "finally",
        "for",
        "from",
        "global",
        "if",
        "import",
        "in",
        "is",
        "lambda",
        "load",
        "nonlocal",
        "not",
        "or",
        "pass",
        "raise",
        "return",
        "try",
        "while",
        "with",
        "yield",
        "True",
        "False",
        "None",
    }
)

DISCRIMINATOR_KEYS: tuple[str, ...] = (
    "kind",
    "type",
    "op",
    "operation",
    "phase",
    "mode",
    "scope",
    "target",
)

NON_IDENT_RE = re.compile(r"[^A-Za-z0-9_]+")
TOKEN_SPLIT_RE = re.compile(r"[^A-Za-z0-9]+")

OBJECT_ONLY_SCHEMA_KEYS: frozenset[str] = frozenset(
    {
        "properties",
        "patternProperties",
        "additionalProperties",
        "required",
        "dependentRequired",
        "dependentSchemas",
        "dependencies",
        "minProperties",
        "maxProperties",
        "propertyNames",
        "unevaluatedProperties",
    }
)

SCHEMA_ANNOTATION_KEYS: frozenset[str] = frozenset(
    {
        "$comment",
        "$defs",
        "$id",
        "$schema",
        "default",
        "deprecated",
        "description",
        "examples",
        "readOnly",
        "title",
        "writeOnly",
    }
)


def is_object_only_schema(node: Any) -> bool:
    """Return True if `node` constrains only object keywords (vacuous for non-object values)."""
    if not isinstance(node, dict) or not node:
        return False
    has_object_kw = False
    for key, val in node.items():
        if key in OBJECT_ONLY_SCHEMA_KEYS:
            has_object_kw = True
        elif key in SCHEMA_ANNOTATION_KEYS:
            continue
        elif key == "not" and is_object_only_schema(val):
            has_object_kw = True
        else:
            return False
    return has_object_kw


def json_value_matches_type(value: Any, schema_type: str) -> bool:
    """Return True if a concrete JSON value satisfies a JSON Schema type name."""
    if schema_type == "null":
        return value is None
    if schema_type == "boolean":
        return isinstance(value, bool)
    if schema_type == "integer":
        return isinstance(value, int) and not isinstance(value, bool)
    if schema_type == "number":
        return isinstance(value, (int, float)) and not isinstance(value, bool)
    if schema_type == "string":
        return isinstance(value, str)
    if schema_type == "array":
        return isinstance(value, list)
    if schema_type == "object":
        return isinstance(value, dict)
    return True


def schema_types_overlap(type_a: str, type_b: str) -> bool:
    """Return True if two JSON Schema type names have a non-empty intersection."""
    if type_a == type_b:
        return True
    return {type_a, type_b} == {"integer", "number"}


def branch_compatible_with_type(branch: Any, schema_type: str) -> bool:
    """Return True if a `oneOf`/`anyOf` branch can match values of `schema_type`."""
    if branch is False:
        return False
    if not isinstance(branch, dict):
        return True
    if "type" in branch:
        b_type = branch["type"]
        if isinstance(b_type, str):
            if not schema_types_overlap(b_type, schema_type):
                return False
        elif isinstance(b_type, list):
            if not any(isinstance(t, str) and schema_types_overlap(t, schema_type) for t in b_type):
                return False
    if "const" in branch:
        if not json_value_matches_type(branch["const"], schema_type):
            return False
    if isinstance(branch.get("enum"), list):
        if not any(json_value_matches_type(v, schema_type) for v in branch["enum"]):
            return False
    return True


def distinct_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    """Reject duplicate JSON object keys when loading a contract snapshot."""
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"Duplicate JSON key: {key!r}")
        result[key] = value
    return result


def load_contracts(path: Path) -> dict[str, Any]:
    """Load and structurally validate a `command-contracts.json` file."""
    text = path.read_text(encoding="utf-8")
    data = json.loads(text, object_pairs_hook=distinct_object)
    if not isinstance(data, dict):
        raise ValueError(f"{path}: top-level JSON value must be an object")
    return data


def is_valid_ident(name: str) -> bool:
    """Return True if `name` is a valid non-keyword Python and Starlark identifier."""
    return name.isidentifier() and name not in RESERVED_KEYWORDS


def pascal_case(text: str) -> str:
    """Convert an arbitrary identifier or path segment to PascalCase."""
    tokens = [tok for tok in TOKEN_SPLIT_RE.split(text) if tok]
    if not tokens:
        return "Item"
    out = "".join(tok[0].upper() + tok[1:] for tok in tokens)
    if out[0].isdigit():
        out = "N" + out
    return out


def assign_param_names(
    raw_names: list[str],
    existing: dict[str, str] | None = None,
) -> tuple[dict[str, str], list[tuple[str, str]]]:
    """Assign collision-free parameter names, preserving valid non-keyword spellings first."""
    name_map = dict(existing) if existing else {}
    used = set(name_map.values())
    deferred: list[str] = []
    for raw_name in sorted(raw_names):
        if raw_name in name_map:
            continue
        if is_valid_ident(raw_name) and raw_name not in used:
            used.add(raw_name)
            name_map[raw_name] = raw_name
        else:
            deferred.append(raw_name)
    for raw_name in deferred:
        emitted = escape_param_name(raw_name, used)
        used.add(emitted)
        name_map[raw_name] = emitted
    wire_renames = sorted((emitted, raw) for raw, emitted in name_map.items() if emitted != raw)
    return name_map, wire_renames


def escape_param_name(raw_name: str, used: set[str]) -> str:
    """Escape a JSON property name to a valid, collision-free Starlark/Python parameter name."""
    candidate = raw_name
    if not candidate.isidentifier():
        candidate = NON_IDENT_RE.sub("_", candidate).strip("_")
        if not candidate:
            candidate = "param"
        if candidate[0].isdigit():
            candidate = "_" + candidate
    while candidate in RESERVED_KEYWORDS or candidate in used:
        candidate += "_"
    return candidate


def format_string_literal(value: str) -> str:
    """Format a Python double-quoted string literal deterministically."""
    return json.dumps(value, ensure_ascii=True)


def format_scalar_literal(value: Any) -> str | None:
    """Format a PEP 586 literal scalar (`bool`, `int`, `str`), or None if unsupported."""
    if isinstance(value, bool):
        return "True" if value else "False"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, str):
        return format_string_literal(value)
    return None


def format_default_value(value: Any) -> str:
    """Format a Python stub default value (`= True`, `= 20`, `= "left"`, or `= ...`)."""
    if value is None:
        return "None"
    if isinstance(value, bool):
        return "True" if value else "False"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, float):
        return repr(value) if math.isfinite(value) else "..."
    if isinstance(value, str):
        return format_string_literal(value)
    return "..."


def literal_sort_key(value: Any) -> tuple[int, Any]:
    """Deterministic sort key for heterogeneous `Literal` values (`bool` < `int` < `str`)."""
    if isinstance(value, bool):
        return (0, int(value))
    if isinstance(value, int):
        return (1, value)
    if isinstance(value, str):
        return (2, value)
    return (3, repr(value))


def split_union_parts(type_expr: str) -> list[str]:
    """Split a top-level PEP 604 union expression without splitting inside brackets."""
    parts: list[str] = []
    depth = 0
    in_str = False
    escaped = False
    start = 0
    i = 0
    n = len(type_expr)
    while i < n:
        ch = type_expr[i]
        if in_str:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_str = False
        else:
            if ch == '"':
                in_str = True
            elif ch in "([":
                depth += 1
            elif ch in ")]":
                depth -= 1
            elif depth == 0 and ch == "|" and i > 0 and type_expr[i - 1 : i + 2] == " | ":
                parts.append(type_expr[start : i - 1].strip())
                start = i + 2
                i += 2
                continue
        i += 1
    parts.append(type_expr[start:].strip())
    return [p for p in parts if p]


def make_union(types: list[str]) -> str:
    """Deduplicate and deterministically sort union members with `None` last."""
    flat: list[str] = []
    for item in types:
        flat.extend(split_union_parts(item))
    unique = set(flat)
    if not unique:
        return "Never"
    if "Any" in unique:
        return "Any"
    if len(unique) > 1 and "Never" in unique:
        unique.discard("Never")
    has_none = "None" in unique
    non_none = sorted(unique - {"None"})
    ordered = non_none + (["None"] if has_none else [])
    return " | ".join(ordered)


def resolve_json_pointer(doc: Any, pointer: str) -> Any:
    """Resolve an internal `#/...` JSON Pointer against `doc`."""
    if not pointer.startswith("#"):
        raise ValueError(f"Unsupported external $ref: {pointer!r}")
    if pointer in ("#", "#/"):
        return doc
    if not pointer.startswith("#/"):
        raise ValueError(f"Unsupported $ref syntax: {pointer!r}")
    current = doc
    for raw_seg in pointer[2:].split("/"):
        seg = raw_seg.replace("~1", "/").replace("~0", "~")
        if isinstance(current, dict) and seg in current:
            current = current[seg]
        elif isinstance(current, list) and seg.isdigit() and int(seg) < len(current):
            current = current[int(seg)]
        else:
            raise KeyError(f"Unresolvable $ref pointer {pointer!r} at segment {seg!r}")
    return current


def deep_merge_property_schema(base: Any, overlay: Any) -> Any:
    """Overlay a branch property refinement onto a base property schema."""
    if not isinstance(base, dict) or not isinstance(overlay, dict):
        return overlay
    merged = dict(base)
    for key, value in overlay.items():
        if key == "properties" and isinstance(value, dict) and isinstance(merged.get("properties"), dict):
            props = dict(merged["properties"])
            for pk, pv in value.items():
                props[pk] = deep_merge_property_schema(props[pk], pv) if pk in props else pv
            merged["properties"] = props
        elif key == "required" and isinstance(value, list) and isinstance(merged.get("required"), list):
            merged["required"] = sorted(set(merged["required"]) | set(value))
        else:
            merged[key] = value
    return merged


def merge_object_branch(base: dict[str, Any], branch: dict[str, Any]) -> dict[str, Any]:
    """Merge a `oneOf`/`anyOf` refinement branch onto a base object schema."""
    merged: dict[str, Any] = {
        k: v for k, v in base.items() if k not in ("oneOf", "anyOf")
    }
    base_props = dict(merged.get("properties", {})) if isinstance(merged.get("properties"), dict) else {}
    branch_props = branch.get("properties", {}) if isinstance(branch.get("properties"), dict) else {}
    for pk, pv in branch_props.items():
        base_props[pk] = deep_merge_property_schema(base_props[pk], pv) if pk in base_props else pv
    if base_props:
        merged["properties"] = base_props

    req = set(merged.get("required", [])) if isinstance(merged.get("required"), list) else set()
    if isinstance(branch.get("required"), list):
        req.update(branch["required"])

    # A single-key `not: {"required": [k]}` forbids property `k` in this branch.
    not_schema = branch.get("not")
    if isinstance(not_schema, dict) and set(not_schema.keys()) == {"required"}:
        not_req = not_schema.get("required")
        if isinstance(not_req, list) and len(not_req) == 1 and isinstance(not_req[0], str):
            forbidden = not_req[0]
            base_props.pop(forbidden, None)
            req.discard(forbidden)

    merged["required"] = sorted(req)
    for key in ("additionalProperties", "allOf", "if", "then", "else", "dependentRequired"):
        if key in branch and key not in merged:
            merged[key] = branch[key]
    return merged


def find_branch_discriminator(branch: dict[str, Any]) -> str | None:
    """Return a clean discriminator string if an object branch has a `const` tag."""
    props = branch.get("properties")
    if not isinstance(props, dict):
        return None
    for key in DISCRIMINATOR_KEYS:
        prop = props.get(key)
        if isinstance(prop, dict) and isinstance(prop.get("const"), str) and prop["const"]:
            return prop["const"]
    string_consts = [
        (k, v["const"])
        for k, v in sorted(props.items())
        if isinstance(v, dict) and isinstance(v.get("const"), str) and v["const"]
    ]
    if len(string_consts) == 1:
        return string_consts[0][1]
    return None


def suggest_variant_suffix(
    branch: dict[str, Any],
    base_required: set[str] | None = None,
) -> str | None:
    """Choose a human-readable PascalCase suffix for a `oneOf`/`anyOf` object variant."""
    disc = find_branch_discriminator(branch)
    if disc is not None:
        return pascal_case(disc)
    if base_required is not None and isinstance(branch.get("required"), list):
        added = sorted(set(branch["required"]) - base_required)
        if len(added) == 1:
            return "With" + pascal_case(added[0])
    props = branch.get("properties")
    if isinstance(props, dict) and len(props) == 1:
        only_key = next(iter(props))
        only_val = props[only_key]
        if isinstance(only_val, dict) and "const" in only_val and base_required is not None:
            const_lit = only_val["const"]
            if isinstance(const_lit, bool):
                return "With" + pascal_case(only_key) + ("True" if const_lit else "False")
            if isinstance(const_lit, str):
                return "With" + pascal_case(only_key) + pascal_case(const_lit)
        return pascal_case(only_key)
    return None


@dataclass
class TypedDictSpec:
    """One emitted `TypedDict` definition."""

    name: str
    fields: list[tuple[str, str, bool]]  # (json_key, type_expr, is_required)
    open_additional: str | None = None  # None if closed, or type_expr if open
    notes: list[str] = field(default_factory=list)

    def structural_key(self) -> tuple[Any, ...]:
        """Return a canonical structural key for deduplicating identical merged branches."""
        return (tuple(self.fields), self.open_additional, tuple(self.notes))


@dataclass
class ParamSpec:
    """One keyword parameter of a command function."""

    emitted_name: str
    wire_name: str
    type_expr: str
    required: bool
    default_expr: str | None = None


@dataclass
class CommandSignature:
    """One call signature (either the sole signature or an `@overload` variant)."""

    params: list[ParamSpec]
    notes: list[str] = field(default_factory=list)


@dataclass
class CommandSpec:
    """One command entry from `commands` or `window_commands`."""

    command_id: str
    section: str  # "commands" or "window_commands"
    scope: str | None
    signatures: list[CommandSignature]
    wire_renames: list[tuple[str, str]]  # (emitted_name, wire_name)
    notes: list[str] = field(default_factory=list)


@dataclass
class NamespaceNode:
    """A node in the command namespace tree (e.g. `pcb`, `schematic`, `ui`)."""

    path: tuple[str, ...]
    children: dict[str, NamespaceNode] = field(default_factory=dict)
    commands: dict[str, CommandSpec] = field(default_factory=dict)

    def sections(self) -> set[str]:
        """Return all sections (`commands`, `window_commands`) present under this node."""
        result = {cmd.section for cmd in self.commands.values()}
        for child in self.children.values():
            result.update(child.sections())
        return result

    def scopes(self) -> set[str]:
        """Return all non-empty scopes present under this node."""
        result = {cmd.scope for cmd in self.commands.values() if cmd.scope}
        for child in self.children.values():
            result.update(child.scopes())
        return result


class InterfaceGenerator:
    """Deterministic generator from `command-contracts.json` to Python/Starlark `.pyi`."""

    def __init__(self, contracts: dict[str, Any]) -> None:
        """Initialize generator state for one parsed contract snapshot."""
        self.contracts = contracts
        self.typed_dicts: dict[str, TypedDictSpec] = {}
        self.typing_imports: set[str] = {"Any", "Final", "TypeAlias"}
        self._active_refs: dict[str, str] = {}
        self._current_params_root: dict[str, Any] = {}

    def generate(self) -> str:
        """Validate the contract snapshot and render the complete `.pyi` stub."""
        api_version = self.contracts.get("command_api_version")
        if isinstance(api_version, bool) or not isinstance(api_version, int) or api_version < 1:
            raise ValueError(f"command_api_version must be a positive integer, got {api_version!r}")

        commands_map = self.contracts.get("commands")
        window_map = self.contracts.get("window_commands")
        if not isinstance(commands_map, dict) or not isinstance(window_map, dict):
            raise ValueError("Both `commands` and `window_commands` must be JSON objects")

        overlap = sorted(set(commands_map) & set(window_map))
        if overlap:
            raise ValueError(f"Commands present in both `commands` and `window_commands`: {overlap}")

        all_entries: list[tuple[str, str, dict[str, Any]]] = []
        for cmd_id in sorted(commands_map):
            all_entries.append((cmd_id, "commands", commands_map[cmd_id]))
        for cmd_id in sorted(window_map):
            all_entries.append((cmd_id, "window_commands", window_map[cmd_id]))
        all_entries.sort(key=lambda item: item[0])

        root_ns = NamespaceNode(path=())
        for cmd_id, section, entry in all_entries:
            if not isinstance(entry, dict):
                raise ValueError(f"{section}.{cmd_id}: entry must be an object")
            parts = cmd_id.split(".")
            if not parts or any(not is_valid_ident(part) for part in parts):
                raise ValueError(f"{section}.{cmd_id}: command ID segments must be valid non-keyword identifiers")
            if parts[0] in ("COMMAND_API_VERSION", "CommandResult"):
                raise ValueError(f"{section}.{cmd_id}: top-level namespace collides with reserved stub symbol")

            spec = self._build_command(cmd_id, section, entry)
            node = root_ns
            for seg in parts[:-1]:
                if seg in node.commands:
                    raise ValueError(f"Command ID {'.'.join((*node.path, seg))!r} collides with namespace prefix of {cmd_id!r}")
                node = node.children.setdefault(seg, NamespaceNode(path=(*node.path, seg)))
            leaf = parts[-1]
            if leaf in node.children or leaf in node.commands:
                raise ValueError(f"Command ID {cmd_id!r} collides with another command or namespace")
            node.commands[leaf] = spec

        output = self._render(api_version, root_ns, len(commands_map), len(window_map))
        # Validate syntactically with Python's parser so broken syntax can never be emitted.
        ast.parse(output, filename="pcbcraft_commands.pyi")
        return output

    def _allocate_typed_dict_name(self, base_name: str) -> str:
        """Allocate a unique deterministic `TypedDict` name."""
        if base_name not in self.typed_dicts:
            return base_name
        index = 2
        while f"{base_name}{index}" in self.typed_dicts:
            index += 1
        return f"{base_name}{index}"

    def _resolve_ref(self, ref: str) -> Any:
        """Resolve a local JSON Pointer `$ref` against command params or root contracts."""
        try:
            return resolve_json_pointer(self._current_params_root, ref)
        except KeyError:
            return resolve_json_pointer(self.contracts, ref)

    def _build_command(self, cmd_id: str, section: str, entry: dict[str, Any]) -> CommandSpec:
        """Build typed signatures for one command entry."""
        params = entry.get("params")
        if not isinstance(params, dict):
            raise ValueError(f"{section}.{cmd_id}: `params` must be an object schema")
        scope = entry.get("scope")
        if scope is not None and not isinstance(scope, str):
            raise ValueError(f"{section}.{cmd_id}: `scope` must be a string if present")

        self._current_params_root = params
        cmd_prefix = [pascal_case(seg) for seg in cmd_id.split(".")]

        top_props = params.get("properties", {})
        if not isinstance(top_props, dict):
            raise ValueError(f"{section}.{cmd_id}: `params.properties` must be an object")

        # Assign stable parameter names: valid non-keyword names keep their exact spelling first,
        # then reserved/non-identifier names are escaped without stealing an existing valid name.
        name_map, wire_renames = assign_param_names(list(top_props))

        top_notes = self._summarize_object_constraints(params, name_map)

        # Handle top-level `oneOf`/`anyOf` via `@overload` signatures.
        branch_kw = "oneOf" if isinstance(params.get("oneOf"), list) else "anyOf" if isinstance(params.get("anyOf"), list) else None
        if branch_kw is not None:
            branches = params[branch_kw]
            # Pre-map base property types once so overloads share identical TypedDict names.
            base_prop_types: dict[str, str] = {}
            for raw_name in sorted(top_props):
                base_prop_types[raw_name] = self._map_schema(top_props[raw_name], [*cmd_prefix, pascal_case(raw_name)])

            signatures: list[CommandSignature] = []
            for idx, branch in enumerate(branches):
                if not isinstance(branch, dict):
                    continue
                merged = merge_object_branch(params, branch)
                sig = self._build_signature_from_object(
                    merged,
                    cmd_prefix,
                    name_map,
                    base_prop_types=base_prop_types,
                    base_props_raw=top_props,
                    variant_index=idx + 1,
                )
                signatures.append(sig)
            if len(signatures) > 1:
                self.typing_imports.add("overload")
            if signatures:
                return CommandSpec(
                    command_id=cmd_id,
                    section=section,
                    scope=scope,
                    signatures=signatures,
                    wire_renames=wire_renames,
                    notes=top_notes,
                )

        sig = self._build_signature_from_object(params, cmd_prefix, name_map)
        return CommandSpec(
            command_id=cmd_id,
            section=section,
            scope=scope,
            signatures=[sig],
            wire_renames=wire_renames,
            notes=top_notes,
        )

    def _build_signature_from_object(
        self,
        obj_schema: dict[str, Any],
        cmd_prefix: list[str],
        name_map: dict[str, str],
        *,
        base_prop_types: dict[str, str] | None = None,
        base_props_raw: dict[str, Any] | None = None,
        variant_index: int | None = None,
    ) -> CommandSignature:
        """Build one `CommandSignature` from an object schema describing command parameters."""
        props = obj_schema.get("properties", {})
        if not isinstance(props, dict):
            props = {}
        required_set = set(obj_schema.get("required", [])) if isinstance(obj_schema.get("required"), list) else set()

        # Collect any additional property names introduced only in this branch.
        local_name_map, _ = assign_param_names(list(props), existing=name_map)

        required_params: list[ParamSpec] = []
        optional_params: list[ParamSpec] = []
        for raw_name in sorted(props, key=lambda k: local_name_map[k]):
            prop_schema = props[raw_name]
            if (
                base_prop_types is not None
                and base_props_raw is not None
                and raw_name in base_prop_types
                and prop_schema == base_props_raw.get(raw_name)
            ):
                type_expr = base_prop_types[raw_name]
            else:
                path = [*cmd_prefix, pascal_case(raw_name)]
                if variant_index is not None:
                    path.append(f"Variant{variant_index}")
                type_expr = self._map_schema(prop_schema, path)

            is_req = raw_name in required_set
            default_expr: str | None = None
            if not is_req:
                if isinstance(prop_schema, dict) and "default" in prop_schema:
                    default_expr = format_default_value(prop_schema["default"])
                else:
                    default_expr = "..."
            param = ParamSpec(
                emitted_name=local_name_map[raw_name],
                wire_name=raw_name,
                type_expr=type_expr,
                required=is_req,
                default_expr=default_expr,
            )
            if is_req:
                required_params.append(param)
            else:
                optional_params.append(param)

        return CommandSignature(params=required_params + optional_params)

    def _summarize_object_constraints(
        self,
        schema: dict[str, Any],
        name_map: dict[str, str] | None = None,
    ) -> list[str]:
        """Summarize cross-field JSON Schema constraints not expressible in static types."""
        notes: list[str] = []
        dep_req = schema.get("dependentRequired")
        if isinstance(dep_req, dict) and dep_req:
            parts = []
            for trigger in sorted(dep_req):
                targets = dep_req[trigger]
                if isinstance(targets, list) and targets:
                    t_name = name_map.get(trigger, trigger) if name_map else trigger
                    req_names = [name_map.get(t, t) if name_map else t for t in sorted(targets)]
                    parts.append(f"`{t_name}` requires {', '.join(f'`{r}`' for r in req_names)}")
            if parts:
                notes.append("Dependent required: " + "; ".join(parts) + ".")
        return notes

    def _map_schema(self, schema: Any, path_parts: list[str], inherited_type: Any = None) -> str:
        """Map any JSON Schema node into a Python/Starlark `.pyi` type expression."""
        if schema is True:
            return "Any"
        if schema is False:
            self.typing_imports.add("Never")
            return "Never"
        if not isinstance(schema, dict):
            return "Any"

        # 1. Resolve local `$ref` with cycle protection.
        if isinstance(schema.get("$ref"), str):
            ref = schema["$ref"]
            if ref in self._active_refs:
                return self._active_refs[ref]
            target = self._resolve_ref(ref)
            siblings = {k: v for k, v in schema.items() if k != "$ref"}
            if siblings and isinstance(target, dict):
                target = deep_merge_property_schema(target, siblings)
            cycle_name = "".join(path_parts) if path_parts else pascal_case(ref.rsplit("/", 1)[-1])
            self._active_refs[ref] = cycle_name
            try:
                return self._map_schema(target, path_parts, inherited_type=inherited_type)
            finally:
                self._active_refs.pop(ref, None)

        # 2. `const`
        if "const" in schema:
            return self._map_const(schema["const"])

        # 3. `enum`
        if isinstance(schema.get("enum"), list):
            return self._map_enum(schema["enum"])

        # 4. Multi-type array, e.g. `type: ["string", "null"]` or `type: ["object", "null"]`.
        schema_type = schema.get("type", inherited_type)
        if isinstance(schema_type, list):
            if not schema_type:
                self.typing_imports.add("Never")
                return "Never"
            branch_types = []
            for sub_type in schema_type:
                sub_schema = dict(schema)
                sub_schema["type"] = sub_type
                branch_types.append(self._map_schema(sub_schema, path_parts))
            return make_union(branch_types)

        # 5. `oneOf` / `anyOf`
        for union_kw in ("oneOf", "anyOf"):
            if isinstance(schema.get(union_kw), list):
                branches = schema[union_kw]
                if isinstance(schema_type, str) and schema_type != "object":
                    compatible = [b for b in branches if branch_compatible_with_type(b, schema_type)]
                    if not compatible:
                        self.typing_imports.add("Never")
                        return "Never"
                    if all(is_object_only_schema(b) for b in compatible):
                        # Object-only refinements (e.g. `{"required": ["a"]}`) are vacuous for
                        # non-object values; fall through to step 6 for the primitive/array type.
                        break
                return self._map_union_branches(schema, union_kw, path_parts, schema_type)

        # 6. Explicit or inferred primitive / container types.
        if schema_type == "string":
            return "str"
        if schema_type == "integer":
            return "int"
        if schema_type == "number":
            return "int | float"
        if schema_type == "boolean":
            return "bool"
        if schema_type == "null":
            return "None"
        if schema_type == "array" or "items" in schema or "prefixItems" in schema:
            return self._map_array(schema, path_parts)
        if (
            schema_type == "object"
            or "properties" in schema
            or "additionalProperties" in schema
            or "allOf" in schema
        ):
            return self._map_object_or_allof(schema, path_parts, schema_type)

        return "Any"

    def _map_const(self, value: Any) -> str:
        """Map a JSON Schema `const` value."""
        if value is None:
            return "None"
        lit = format_scalar_literal(value)
        if lit is not None:
            self.typing_imports.add("Literal")
            return f"Literal[{lit}]"
        if isinstance(value, float):
            return "float"
        if isinstance(value, list):
            return "list[Any]"
        if isinstance(value, dict):
            return "dict[str, Any]"
        return "Any"

    def _map_enum(self, values: list[Any]) -> str:
        """Map a JSON Schema `enum` list into sorted `Literal[...]` / union types."""
        if not values:
            self.typing_imports.add("Never")
            return "Never"
        has_null = False
        literal_seen: dict[tuple[type, Any], Any] = {}
        fallback_types: list[str] = []
        for item in values:
            if item is None:
                has_null = True
            elif isinstance(item, (bool, int, str)):
                literal_seen[(type(item), item)] = item
            elif isinstance(item, float):
                fallback_types.append("float")
            elif isinstance(item, list):
                fallback_types.append("list[Any]")
            elif isinstance(item, dict):
                fallback_types.append("dict[str, Any]")
            else:
                fallback_types.append("Any")

        parts: list[str] = []
        if literal_seen:
            self.typing_imports.add("Literal")
            ordered = sorted(literal_seen.values(), key=literal_sort_key)
            formatted = [format_scalar_literal(v) for v in ordered]
            parts.append(f"Literal[{', '.join(f for f in formatted if f is not None)}]")
        parts.extend(fallback_types)
        if has_null:
            parts.append("None")
        return make_union(parts)

    def _map_array(self, schema: dict[str, Any], path_parts: list[str]) -> str:
        """Map a JSON Schema array (`items` and/or `prefixItems`)."""
        prefix_items = schema.get("prefixItems")
        items = schema.get("items")

        # JSON Schema 2020-12 tuple (`prefixItems`) or Draft-07 tuple (`items: [...]`).
        if isinstance(prefix_items, list) or isinstance(items, list):
            tuple_schemas = prefix_items if isinstance(prefix_items, list) else items
            assert isinstance(tuple_schemas, list)
            elem_types = [
                self._map_schema(elem, [*path_parts, f"Item{i + 1}"])
                for i, elem in enumerate(tuple_schemas)
            ]
            tail = items if isinstance(prefix_items, list) else schema.get("additionalItems")
            closed_by_bounds = (
                isinstance(schema.get("maxItems"), int)
                and schema["maxItems"] == len(elem_types)
            )
            if tail is False or (tail is None and closed_by_bounds):
                if not elem_types:
                    return "tuple[()]"
                return f"tuple[{', '.join(elem_types)}]"
            if isinstance(tail, dict):
                tail_type = self._map_schema(tail, [*path_parts, "Item"])
                return f"list[{make_union([*elem_types, tail_type])}]"
            return f"list[{make_union([*elem_types, 'Any'])}]"

        if isinstance(items, dict):
            item_type = self._map_schema(items, [*path_parts, "Item"])
            return f"list[{item_type}]"
        if items is False:
            return "tuple[()]"
        return "list[Any]"

    def _map_union_branches(
        self,
        schema: dict[str, Any],
        union_kw: str,
        path_parts: list[str],
        outer_type: Any,
    ) -> str:
        """Map `oneOf` or `anyOf`, handling both pure unions and object refinements."""
        branches = schema[union_kw]
        if isinstance(outer_type, str):
            branches = [b for b in branches if branch_compatible_with_type(b, outer_type)]
        if not branches:
            self.typing_imports.add("Never")
            return "Never"

        # Case A: Outer schema is an object (or untyped) with `properties` refined by `oneOf`/`anyOf`.
        if outer_type in (None, "object") and isinstance(schema.get("properties"), dict) and schema["properties"]:
            base_required = set(schema.get("required", [])) if isinstance(schema.get("required"), list) else set()
            merged_branches: list[tuple[dict[str, Any], str | None]] = []
            non_object_types: list[str] = []
            for branch in branches:
                if not isinstance(branch, dict):
                    if branch is True:
                        non_object_types.append("Any")
                    continue
                if outer_type is None and not branch_compatible_with_type(branch, "object"):
                    non_object_types.append(self._map_schema(branch, path_parts))
                    continue
                merged = merge_object_branch(schema, branch)
                suffix = suggest_variant_suffix(branch, base_required=base_required)
                merged_branches.append((merged, suffix))

            # Build specs and deduplicate structurally identical branches.
            raw_specs: list[tuple[TypedDictSpec, str | None]] = []
            seen_structs: set[tuple[Any, ...]] = set()
            for merged, suffix in merged_branches:
                spec = self._build_typed_dict_spec(merged, path_parts)
                key = spec.structural_key()
                if key not in seen_structs:
                    seen_structs.add(key)
                    raw_specs.append((spec, suffix))

            member_types = list(non_object_types)
            if len(raw_specs) == 1:
                only_spec = raw_specs[0][0]
                member_types.append(self._register_typed_dict(only_spec, "".join(path_parts)))
            elif raw_specs:
                suffixes = self._disambiguate_suffixes([s for _, s in raw_specs])
                for (spec, _), suffix in zip(raw_specs, suffixes):
                    member_types.append(self._register_typed_dict(spec, "".join([*path_parts, suffix])))
            return make_union(member_types)

        # Case B: Pure `oneOf` / `anyOf` union.
        object_branch_indices: list[int] = []
        for idx, branch in enumerate(branches):
            if isinstance(branch, dict) and self._is_structured_object(branch, outer_type):
                object_branch_indices.append(idx)

        raw_suffixes: list[str | None] = []
        if len(object_branch_indices) > 1:
            for idx in object_branch_indices:
                raw_suffixes.append(suggest_variant_suffix(branches[idx]))
            resolved_suffixes = dict(zip(object_branch_indices, self._disambiguate_suffixes(raw_suffixes)))
        else:
            resolved_suffixes = {}

        member_types = []
        for idx, branch in enumerate(branches):
            if idx in resolved_suffixes:
                branch_path = [*path_parts, resolved_suffixes[idx]]
            else:
                branch_path = path_parts
            member_types.append(self._map_schema(branch, branch_path, inherited_type=outer_type))
        return make_union(member_types)

    def _is_structured_object(self, schema: dict[str, Any], inherited_type: Any = None) -> bool:
        """Return True if a schema will emit a named `TypedDict`."""
        if "const" in schema or "enum" in schema:
            return False
        if isinstance(schema.get("properties"), dict) and schema["properties"]:
            return True
        if isinstance(schema.get("allOf"), list):
            for sub in schema["allOf"]:
                if isinstance(sub, dict) and (
                    isinstance(sub.get("properties"), dict)
                    or (isinstance(sub.get("then"), dict) and isinstance(sub["then"].get("properties"), dict))
                ):
                    return True
        return False

    def _disambiguate_suffixes(self, raw_suffixes: list[str | None]) -> list[str]:
        """Produce deterministic, unique variant suffixes from optional suggestions."""
        counts: dict[str, int] = {}
        for item in raw_suffixes:
            if item is not None:
                counts[item] = counts.get(item, 0) + 1
        seen: dict[str, int] = {}
        result: list[str] = []
        for idx, item in enumerate(raw_suffixes, start=1):
            if item is None:
                result.append(f"Variant{idx}")
            elif counts[item] == 1:
                result.append(item)
            else:
                seen[item] = seen.get(item, 0) + 1
                result.append(f"{item}{seen[item]}")
        return result

    def _map_object_or_allof(
        self,
        schema: dict[str, Any],
        path_parts: list[str],
        schema_type: Any,
    ) -> str:
        """Map an object schema (including `allOf` / `if` / `then` property declarations)."""
        merged_props, merged_req, has_structured = self._collect_object_properties(schema)
        addl = schema.get("additionalProperties")

        if has_structured or (schema_type == "object" and isinstance(schema.get("properties"), dict) and addl is False):
            spec = self._build_typed_dict_spec(schema, path_parts)
            return self._register_typed_dict(spec, "".join(path_parts))

        if isinstance(addl, dict):
            val_type = self._map_schema(addl, [*path_parts, "Value"])
            return f"dict[str, {val_type}]"

        if schema_type == "object" or "additionalProperties" in schema:
            return "dict[str, Any]"

        # Non-object `allOf` (e.g., composed primitive constraints).
        all_of = schema.get("allOf")
        if isinstance(all_of, list) and all_of:
            mapped = [
                self._map_schema(sub, path_parts)
                for sub in all_of
                if isinstance(sub, dict) and "if" not in sub and "not" not in sub
            ]
            non_any = [t for t in mapped if t != "Any"]
            if len(non_any) == 1:
                return non_any[0]
            if non_any:
                return make_union(non_any)

        return "Any"

    def _collect_object_properties(
        self,
        schema: dict[str, Any],
    ) -> tuple[dict[str, Any], set[str], bool]:
        """Collect properties and required keys from an object schema, `allOf`, and `if`/`then`/`else`."""
        props: dict[str, Any] = {}
        req: set[str] = set()

        if isinstance(schema.get("properties"), dict):
            props.update(schema["properties"])
        if isinstance(schema.get("required"), list):
            req.update(schema["required"])

        def absorb_conditional(node: dict[str, Any]) -> None:
            """Include conditional `then`/`else` property schemas as optional fields."""
            for branch_key in ("then", "else"):
                branch = node.get(branch_key)
                if isinstance(branch, dict) and isinstance(branch.get("properties"), dict):
                    for pk, pv in branch["properties"].items():
                        if pk not in props:
                            props[pk] = pv

        if "if" in schema:
            absorb_conditional(schema)

        if isinstance(schema.get("allOf"), list):
            for sub in schema["allOf"]:
                if not isinstance(sub, dict):
                    continue
                if "if" in sub:
                    absorb_conditional(sub)
                elif "not" not in sub:
                    if isinstance(sub.get("properties"), dict):
                        for pk, pv in sub["properties"].items():
                            props[pk] = deep_merge_property_schema(props[pk], pv) if pk in props else pv
                    if isinstance(sub.get("required"), list):
                        req.update(sub["required"])

        return props, req, bool(props)

    def _build_typed_dict_spec(self, schema: dict[str, Any], path_parts: list[str]) -> TypedDictSpec:
        """Construct a `TypedDictSpec` (without registering its final name yet)."""
        props, req, _ = self._collect_object_properties(schema)
        fields_list: list[tuple[str, str, bool]] = []
        for prop_name in sorted(props):
            prop_type = self._map_schema(props[prop_name], [*path_parts, pascal_case(prop_name)])
            is_req = prop_name in req
            if not is_req:
                self.typing_imports.add("NotRequired")
            fields_list.append((prop_name, prop_type, is_req))

        addl = schema.get("additionalProperties")
        open_additional: str | None = None
        if addl is True or addl is None:
            if addl is True or "additionalProperties" not in schema:
                open_additional = "Any"
        elif isinstance(addl, dict):
            open_additional = self._map_schema(addl, [*path_parts, "Extra"])

        notes = self._summarize_object_constraints(schema)
        return TypedDictSpec(
            name="",
            fields=fields_list,
            open_additional=open_additional,
            notes=notes,
        )

    def _register_typed_dict(self, spec: TypedDictSpec, preferred_name: str) -> str:
        """Register a `TypedDictSpec` under a unique deterministic name and return that name."""
        self.typing_imports.add("TypedDict")
        existing = self.typed_dicts.get(preferred_name)
        if existing is not None and existing.structural_key() == spec.structural_key():
            return preferred_name
        name = self._allocate_typed_dict_name(preferred_name)
        spec.name = name
        self.typed_dicts[name] = spec
        return name

    def _render(
        self,
        api_version: int,
        root_ns: NamespaceNode,
        num_commands: int,
        num_window_commands: int,
    ) -> str:
        """Render the complete, deterministically sorted `.pyi` stub text."""
        body_lines: list[str] = [
            f"COMMAND_API_VERSION: Final[int] = {api_version}",
            "CommandResult: TypeAlias = dict[str, Any]",
        ]

        # 1. Emit all TypedDict definitions sorted alphabetically by name.
        for name in sorted(self.typed_dicts):
            body_lines.append("")
            body_lines.extend(self._render_typed_dict(self.typed_dicts[name]))

        # 2. Emit namespace classes in bottom-up deterministic sorted order.
        ns_classes = self._collect_namespaces(root_ns)
        for ns in ns_classes:
            body_lines.append("")
            body_lines.extend(self._render_namespace_class(ns))

        # 3. Emit any top-level (non-namespaced) functions if present.
        for method_name in sorted(root_ns.commands):
            body_lines.append("")
            body_lines.extend(self._render_command_def(method_name, root_ns.commands[method_name], indent="", is_method=False))

        # 4. Emit top-level namespace bindings sorted alphabetically.
        if root_ns.children:
            body_lines.append("")
            for ns_name in sorted(root_ns.children):
                cls_name = self._namespace_class_name((ns_name,))
                body_lines.append(f"{ns_name}: {cls_name}")

        body_lines.append("")
        body_text = "\n".join(body_lines)
        body_tree = ast.parse(body_text, filename="pcbcraft_commands.pyi")
        used_names = {
            node.id
            for node in ast.walk(body_tree)
            if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load)
        }
        active_typing_imports = sorted(self.typing_imports & used_names)

        header_lines: list[str] = [
            "# DO NOT EDIT: generated from docs/schemas/command-contracts.json",
            "# Regenerate with: python3 scripts/generate_command_interface.py --write",
            "#",
            "# Canonical typed command interface for PCBcraft Starlark script mode",
            "# (starlark 0.14.x with top-level statements enabled).",
            f"# Source contract: command_api_version={api_version} "
            f"({num_commands} commands, {num_window_commands} window_commands).",
            "#",
            "# Calling conventions:",
            "# - Each command is exposed under its exact dot-separated namespace",
            "#   (for example `pcb.add_via(...)`, `schematic.draw_wire(...)`, `ui.drag(...)`).",
            "# - All command parameters are keyword-only (`*`).",
            "# - Optional parameters use `= ...` (or their schema scalar default) and may be omitted;",
            "#   `| None` is emitted only when the JSON Schema explicitly accepts `null`.",
            "# - Top-level parameter names that collide with Python/Starlark reserved keywords",
            "#   are escaped with a trailing underscore (for example `class_` -> wire key `\"class\"`,",
            "#   `from_` -> wire key `\"from\"`).",
            "",
            "from __future__ import annotations",
            "",
            f"from typing import {', '.join(active_typing_imports)}",
            "",
        ]
        return "\n".join(header_lines + body_lines)

    def _render_typed_dict(self, spec: TypedDictSpec) -> list[str]:
        """Render one `TypedDict` using class syntax or functional syntax when required."""
        use_class = all(is_valid_ident(key) for key, _, _ in spec.fields)
        doc_parts: list[str] = []
        if spec.open_additional is not None:
            if spec.open_additional == "Any":
                doc_parts.append("Allows additional properties.")
            else:
                doc_parts.append(f"Allows additional properties of type `{spec.open_additional}`.")
        doc_parts.extend(spec.notes)

        if use_class:
            out = [f"class {spec.name}(TypedDict):"]
            if doc_parts:
                out.append(f'    """{" ".join(doc_parts)}"""')
            if not spec.fields:
                if not doc_parts:
                    out.append("    pass")
            else:
                for key, type_expr, is_req in spec.fields:
                    ann = type_expr if is_req else f"NotRequired[{type_expr}]"
                    out.append(f"    {key}: {ann}")
            return out

        out = []
        if doc_parts:
            out.append(f"# {' '.join(doc_parts)}")
        out.append(f"{spec.name} = TypedDict(")
        out.append(f'    "{spec.name}",')
        out.append("    {")
        for key, type_expr, is_req in spec.fields:
            ann = type_expr if is_req else f"NotRequired[{type_expr}]"
            out.append(f"        {format_string_literal(key)}: {ann},")
        out.append("    },")
        out.append(")")
        return out

    def _namespace_class_name(self, path: tuple[str, ...]) -> str:
        """Format the internal stub class name for a namespace path."""
        return "_" + "".join(pascal_case(seg) for seg in path) + "Namespace"

    def _collect_namespaces(self, root_ns: NamespaceNode) -> list[NamespaceNode]:
        """Collect all namespace nodes in deterministic sorted order."""
        collected: list[NamespaceNode] = []

        def visit(node: NamespaceNode) -> None:
            """Collect child namespaces recursively."""
            for name in sorted(node.children):
                child = node.children[name]
                visit(child)
                collected.append(child)

        visit(root_ns)
        collected.sort(key=lambda n: n.path)
        return collected

    def _render_namespace_class(self, node: NamespaceNode) -> list[str]:
        """Render one namespace class with its nested child namespaces and command methods."""
        cls_name = self._namespace_class_name(node.path)
        ns_label = ".".join(node.path)
        sections = node.sections()
        scopes = sorted(node.scopes())
        if sections == {"commands"}:
            doc = f"Project commands in the `{ns_label}` namespace."
        elif sections == {"window_commands"}:
            scope_note = f" (scope: {', '.join(f'`{s}`' for s in scopes)})" if scopes else ""
            doc = f"Live-editor window commands in the `{ns_label}` namespace{scope_note}."
        else:
            doc = f"Commands in the `{ns_label}` namespace (project and window commands)."

        out = [f"class {cls_name}:", f'    """{doc}"""']
        for child_name in sorted(node.children):
            child_cls = self._namespace_class_name(node.children[child_name].path)
            out.append(f"    {child_name}: {child_cls}")
        mixed = len(sections) > 1
        for method_name in sorted(node.commands):
            out.extend(
                self._render_command_def(
                    method_name,
                    node.commands[method_name],
                    indent="    ",
                    is_method=True,
                    note_section=mixed,
                )
            )
        return out

    def _render_command_def(
        self,
        method_name: str,
        spec: CommandSpec,
        *,
        indent: str,
        is_method: bool,
        note_section: bool = False,
    ) -> list[str]:
        """Render one command method (or overloaded method set)."""
        doc_parts: list[str] = []
        if note_section:
            if spec.section == "window_commands":
                scope_s = f" (scope: `{spec.scope}`)" if spec.scope else ""
                doc_parts.append(f"Window command `{spec.command_id}`{scope_s}.")
            else:
                doc_parts.append(f"Project command `{spec.command_id}`.")
        if spec.wire_renames:
            mappings = ", ".join(f"`{e}` -> `{format_string_literal(w)}`" for e, w in spec.wire_renames)
            doc_parts.append(f"Wire parameters: {mappings}.")
        doc_parts.extend(spec.notes)
        docstring = " ".join(doc_parts) if doc_parts else None

        is_overloaded = len(spec.signatures) > 1
        out: list[str] = []
        for idx, sig in enumerate(spec.signatures):
            if is_overloaded:
                out.append(f"{indent}@overload")
            self_param = "_self" if any(p.emitted_name == "self" for p in sig.params) else "self"
            sig_doc = docstring if idx == 0 else None

            if not sig.params:
                head = f"{indent}def {method_name}({self_param if is_method else ''}) -> CommandResult:"
                if sig_doc:
                    out.append(head)
                    out.append(f'{indent}    """{sig_doc}"""')
                    out.append(f"{indent}    ...")
                else:
                    out.append(f"{head} ...")
                continue

            out.append(f"{indent}def {method_name}(")
            if is_method:
                out.append(f"{indent}    {self_param},")
            out.append(f"{indent}    *,")
            for param in sig.params:
                if param.required:
                    out.append(f"{indent}    {param.emitted_name}: {param.type_expr},")
                else:
                    out.append(f"{indent}    {param.emitted_name}: {param.type_expr} = {param.default_expr},")
            if sig_doc:
                out.append(f"{indent}) -> CommandResult:")
                out.append(f'{indent}    """{sig_doc}"""')
                out.append(f"{indent}    ...")
            else:
                out.append(f"{indent}) -> CommandResult: ...")
        return out


def generate_interface(contracts: dict[str, Any]) -> str:
    """Generate the canonical `.pyi` stub text from parsed `command-contracts.json` data."""
    return InterfaceGenerator(contracts).generate()


def generate_interface_from_path(input_path: Path = DEFAULT_INPUT) -> str:
    """Load `input_path` and generate the canonical `.pyi` stub text."""
    return generate_interface(load_contracts(input_path))


def diff_interface(expected: str, actual: str, path_label: str) -> str:
    """Return a unified diff between committed (`actual`) and regenerated (`expected`) stubs."""
    return "".join(
        difflib.unified_diff(
            actual.splitlines(keepends=True),
            expected.splitlines(keepends=True),
            fromfile=f"{path_label} (committed)",
            tofile=f"{path_label} (regenerated)",
        )
    )


def main(argv: list[str] | None = None) -> int:
    """CLI entrypoint supporting `--write`, `--check`, and `--stdout`."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--input",
        type=Path,
        default=DEFAULT_INPUT,
        help="Path to command-contracts.json (default: docs/schemas/command-contracts.json)",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=DEFAULT_OUTPUT,
        help="Path to generated .pyi stub (default: docs/schemas/pcbcraft_commands.pyi)",
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--write",
        action="store_true",
        help="Write the regenerated interface to --output",
    )
    mode.add_argument(
        "--check",
        action="store_true",
        help="Verify --output matches the regenerated interface without writing",
    )
    mode.add_argument(
        "--stdout",
        action="store_true",
        help="Print the regenerated interface to stdout",
    )
    args = parser.parse_args(argv)

    generated = generate_interface_from_path(args.input)

    if args.stdout:
        sys.stdout.write(generated)
        return 0

    if args.check:
        if not args.output.is_file():
            sys.stderr.write(
                f"Missing generated interface: {args.output}\n"
                "Regenerate with: python3 scripts/generate_command_interface.py --write\n"
            )
            return 1
        committed = args.output.read_text(encoding="utf-8")
        if committed != generated:
            diff = diff_interface(generated, committed, str(args.output))
            sys.stderr.write(
                "Generated command interface is out of date with command-contracts.json.\n"
                "Regenerate with: python3 scripts/generate_command_interface.py --write\n\n"
                f"{diff}"
            )
            return 1
        return 0

    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(generated, encoding="utf-8", newline="\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
