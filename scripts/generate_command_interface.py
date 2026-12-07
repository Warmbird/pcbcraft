#!/usr/bin/env python3
"""Generate the canonical JavaScript/TypeScript `.d.ts` typed command interface from `docs/schemas/command-contracts.json`.

Reads both `commands` and `window_commands` from the committed command contract
snapshot and emits one deterministic `.d.ts` declaration file defining namespace
interfaces, global namespace bindings, typed options objects, and result
interfaces matching the JavaScript script API.

Uses Python 3.10+ standard library only.
"""
from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import difflib
import json
import math
from pathlib import Path
import re
import sys
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_INPUT = ROOT / "docs/schemas/command-contracts.json"
DEFAULT_OUTPUT = ROOT / "docs/schemas/pcbcraft_commands.d.ts"

# ECMAScript reserved words and strict-mode future reserved words that cannot be
# used as binding identifiers (`declare const`, `declare function`, `interface`, `type`,
# or parameter names). Note: JavaScript object/interface property names allow these
# unquoted (`IdentifierName`).
JS_RESERVED_KEYWORDS: frozenset[str] = frozenset(
    {
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "let",
        "new",
        "null",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
    }
)

RESERVED_TOP_LEVEL_SYMBOLS: frozenset[str] = frozenset(
    {
        "COMMAND_API_VERSION",
        "CommandResult",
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

JS_IDENT_RE = re.compile(r"^[A-Za-z_$][A-Za-z0-9_$]*$")
NUMERIC_LITERAL_RE = re.compile(r"^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$")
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


def is_valid_js_ident(name: str) -> bool:
    """Return True if `name` is a valid unquoted JavaScript identifier name (`IdentifierName`)."""
    return bool(JS_IDENT_RE.match(name))


def is_valid_js_binding_ident(name: str) -> bool:
    """Return True if `name` is a valid non-reserved JavaScript binding identifier."""
    return is_valid_js_ident(name) and name not in JS_RESERVED_KEYWORDS


def pascal_case(text: str) -> str:
    """Convert an arbitrary identifier or path segment to PascalCase."""
    tokens = [tok for tok in TOKEN_SPLIT_RE.split(text) if tok]
    if not tokens:
        return "Item"
    out = "".join(tok[0].upper() + tok[1:] for tok in tokens)
    if out[0].isdigit():
        out = "N" + out
    return out


def format_string_literal(value: str) -> str:
    """Format a JavaScript/TypeScript double-quoted string literal deterministically."""
    return json.dumps(value, ensure_ascii=True)


def format_property_name(name: str) -> str:
    """Emit a TypeScript interface property name, quoting names that are not valid JS identifiers."""
    if is_valid_js_ident(name):
        return name
    return format_string_literal(name)


def format_method_name(name: str) -> str:
    """Emit a TypeScript interface method name (`"new"` is quoted so TS does not parse a construct signature)."""
    if name == "new" or not is_valid_js_ident(name):
        return format_string_literal(name)
    return name


def format_jsdoc(text: str, indent: str = "") -> str:
    """Format a single-line JSDoc comment safely (escaping any embedded `*/`)."""
    safe = text.replace("*/", "*\\/")
    return f"{indent}/** {safe} */"


def format_scalar_literal(value: Any) -> str | None:
    """Format a TypeScript scalar literal (`boolean`, `number`, `string`), or None if unsupported."""
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, float):
        return json.dumps(value) if math.isfinite(value) else None
    if isinstance(value, str):
        return format_string_literal(value)
    return None


def format_default_value(value: Any) -> str | None:
    """Format a JSON Schema `default` value for a JSDoc `@default` tag."""
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, float):
        return json.dumps(value) if math.isfinite(value) else None
    if isinstance(value, str):
        return format_string_literal(value)
    if isinstance(value, (list, dict)):
        try:
            return json.dumps(value, ensure_ascii=True, sort_keys=True, allow_nan=False)
        except ValueError:
            return None
    return None


def literal_sort_key(value: Any) -> tuple[int, Any]:
    """Deterministic sort key for heterogeneous scalar literals (`bool` < `int`/`float` < `str`)."""
    if isinstance(value, bool):
        return (0, int(value))
    if isinstance(value, (int, float)):
        return (1, float(value))
    if isinstance(value, str):
        return (2, value)
    return (3, repr(value))


def split_union_parts(type_expr: str) -> list[str]:
    """Split a top-level TypeScript union expression without splitting inside brackets or strings."""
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
            elif ch in "([<{":
                depth += 1
            elif ch in ")]>}":
                depth -= 1
            elif depth == 0 and ch == "|" and i > 0 and type_expr[i - 1 : i + 2] == " | ":
                parts.append(type_expr[start : i - 1].strip())
                start = i + 2
                i += 2
                continue
        i += 1
    parts.append(type_expr[start:].strip())
    return [p for p in parts if p]


def union_member_sort_key(member: str) -> tuple[int, Any]:
    """Deterministic sort key for TypeScript union members.

    Order: non-literal types alphabetically, then `boolean` literals (`false` < `true`),
    then numeric literals numerically, then string literals by decoded value, then
    `null`, then `undefined`.
    """
    if member == "null":
        return (4, "")
    if member == "undefined":
        return (5, "")
    if member == "false":
        return (1, 0)
    if member == "true":
        return (1, 1)
    if member.startswith('"') and member.endswith('"') and len(member) >= 2:
        try:
            decoded = json.loads(member)
            if isinstance(decoded, str):
                return (3, decoded)
        except ValueError:
            pass
    if NUMERIC_LITERAL_RE.match(member):
        return (2, (float(member), member))
    return (0, member)


def make_union(types: list[str]) -> str:
    """Deduplicate and deterministically sort TypeScript union members with `null` last."""
    flat: list[str] = []
    for item in types:
        flat.extend(split_union_parts(item))
    unique = set(flat)
    if not unique:
        return "never"
    if "unknown" in unique:
        return "unknown"
    if len(unique) > 1 and "never" in unique:
        unique.discard("never")
    ordered = sorted(unique, key=union_member_sort_key)
    return " | ".join(ordered)


def format_array_type(elem_type: str) -> str:
    """Format a TypeScript array type, parenthesizing union element types for precedence."""
    if len(split_union_parts(elem_type)) > 1:
        return f"({elem_type})[]"
    return f"{elem_type}[]"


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
class FieldSpec:
    """One property of a TypeScript interface."""

    name: str
    type_expr: str
    required: bool
    default_expr: str | None = None


@dataclass
class InterfaceSpec:
    """One emitted TypeScript `interface` definition."""

    name: str
    fields: list[FieldSpec]
    open_additional: str | None = None  # None if closed, or value type_expr if open
    notes: list[str] = field(default_factory=list)

    def structural_key(self) -> tuple[Any, ...]:
        """Return a canonical structural key for deduplicating identical merged branches."""
        return (
            tuple((f.name, f.type_expr, f.required, f.default_expr) for f in self.fields),
            self.open_additional,
            tuple(self.notes),
        )


@dataclass
class TypeAliasSpec:
    """One emitted TypeScript `type` alias definition (for discriminated unions)."""

    name: str
    type_expr: str
    notes: list[str] = field(default_factory=list)


@dataclass
class CommandSpec:
    """One command entry from `commands` or `window_commands`."""

    command_id: str
    section: str  # "commands" or "window_commands"
    scope: str | None
    params_type: str | None  # None when command takes zero arguments
    params_optional: bool
    result_type: str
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


# ---------------------------------------------------------------------------
# Pure-Python TypeScript `.d.ts` lexer and recursive-descent syntax validator
# ---------------------------------------------------------------------------


class DtsSyntaxError(ValueError):
    """Raised when generated `.d.ts` output violates TypeScript declaration syntax."""


@dataclass(frozen=True)
class DtsToken:
    """One lexical token from a `.d.ts` file."""

    kind: str  # IDENT, STRING, NUMBER, PUNCT, EOF
    value: str
    line: int
    col: int


@dataclass(frozen=True)
class DtsPropertyMember:
    """A parsed property signature inside a TypeScript `interface`."""

    name: str
    quoted: bool
    readonly: bool
    optional: bool
    type_expr: str


@dataclass(frozen=True)
class DtsIndexMember:
    """A parsed string index signature inside a TypeScript `interface`."""

    key_name: str
    key_type: str
    value_type: str
    readonly: bool


@dataclass(frozen=True)
class DtsParam:
    """A parsed function or method parameter."""

    name: str
    optional: bool
    type_expr: str


@dataclass(frozen=True)
class DtsMethodMember:
    """A parsed method signature inside a TypeScript `interface`."""

    name: str
    quoted: bool
    optional: bool
    params: tuple[DtsParam, ...]
    return_type: str


@dataclass(frozen=True)
class DtsInterfaceDecl:
    """A parsed top-level `interface` declaration."""

    name: str
    properties: tuple[DtsPropertyMember, ...]
    indexes: tuple[DtsIndexMember, ...]
    methods: tuple[DtsMethodMember, ...]


@dataclass(frozen=True)
class DtsTypeAliasDecl:
    """A parsed top-level `type` alias declaration."""

    name: str
    type_expr: str


@dataclass(frozen=True)
class DtsConstDecl:
    """A parsed top-level `declare const` declaration."""

    name: str
    type_expr: str


@dataclass(frozen=True)
class DtsFuncDecl:
    """A parsed top-level `declare function` declaration."""

    name: str
    params: tuple[DtsParam, ...]
    return_type: str


@dataclass(frozen=True)
class DtsProgram:
    """Parsed AST summary of a `.d.ts` declaration file."""

    consts: dict[str, DtsConstDecl]
    functions: dict[str, list[DtsFuncDecl]]
    interfaces: dict[str, DtsInterfaceDecl]
    type_aliases: dict[str, DtsTypeAliasDecl]
    referenced_types: set[str]


DTS_PUNCTUATORS: frozenset[str] = frozenset("{}()[]<>:;,?|=-")
DTS_PRIMITIVE_TYPES: frozenset[str] = frozenset(
    {"string", "number", "boolean", "null", "undefined", "unknown", "never", "any", "void", "true", "false"}
)
DTS_BUILTIN_GENERICS: frozenset[str] = frozenset({"Record", "Array", "ReadonlyArray"})


def tokenize_dts(source: str) -> list[DtsToken]:
    """Tokenize a TypeScript `.d.ts` source string, rejecting lexical errors."""
    tokens: list[DtsToken] = []
    i = 0
    n = len(source)
    line = 1
    col = 1

    while i < n:
        ch = source[i]

        # Whitespace
        if ch in " \t\r":
            i += 1
            col += 1
            continue
        if ch == "\n":
            i += 1
            line += 1
            col = 1
            continue

        # Comments
        if ch == "/" and i + 1 < n and source[i + 1] == "/":
            i += 2
            col += 2
            while i < n and source[i] != "\n":
                i += 1
                col += 1
            continue
        if ch == "/" and i + 1 < n and source[i + 1] == "*":
            start_line, start_col = line, col
            i += 2
            col += 2
            closed = False
            while i + 1 < n:
                if source[i] == "*" and source[i + 1] == "/":
                    i += 2
                    col += 2
                    closed = True
                    break
                if source[i] == "\n":
                    line += 1
                    col = 1
                else:
                    col += 1
                i += 1
            if not closed:
                raise DtsSyntaxError(f"Unterminated block comment at {start_line}:{start_col}")
            continue

        # Double-quoted string literal
        if ch == '"':
            start_i = i
            start_line, start_col = line, col
            i += 1
            col += 1
            escaped = False
            closed = False
            while i < n:
                c = source[i]
                if c == "\n":
                    raise DtsSyntaxError(f"Unterminated string literal at {start_line}:{start_col}")
                i += 1
                col += 1
                if escaped:
                    escaped = False
                elif c == "\\":
                    escaped = True
                elif c == '"':
                    closed = True
                    break
            if not closed:
                raise DtsSyntaxError(f"Unterminated string literal at {start_line}:{start_col}")
            raw = source[start_i:i]
            try:
                decoded = json.loads(raw)
                if not isinstance(decoded, str):
                    raise ValueError("not a string")
            except ValueError as exc:
                raise DtsSyntaxError(f"Invalid string literal {raw!r} at {start_line}:{start_col}") from exc
            tokens.append(DtsToken("STRING", raw, start_line, start_col))
            continue

        # Number literal (non-negative; unary `-` is handled in type parser)
        if ch.isdigit():
            start_i = i
            start_col = col
            while i < n and source[i].isdigit():
                i += 1
                col += 1
            if i < n and source[i] == "." and i + 1 < n and source[i + 1].isdigit():
                i += 1
                col += 1
                while i < n and source[i].isdigit():
                    i += 1
                    col += 1
            if i < n and source[i] in "eE":
                i += 1
                col += 1
                if i < n and source[i] in "+-":
                    i += 1
                    col += 1
                if i >= n or not source[i].isdigit():
                    raise DtsSyntaxError(f"Malformed exponent in number literal at {line}:{start_col}")
                while i < n and source[i].isdigit():
                    i += 1
                    col += 1
            raw = source[start_i:i]
            if not NUMERIC_LITERAL_RE.match(raw):
                raise DtsSyntaxError(f"Invalid number literal {raw!r} at {line}:{start_col}")
            tokens.append(DtsToken("NUMBER", raw, line, start_col))
            continue

        # Identifier / keyword
        if ch.isalpha() or ch in "_$":
            start_i = i
            start_col = col
            i += 1
            col += 1
            while i < n and (source[i].isalnum() or source[i] in "_$"):
                i += 1
                col += 1
            tokens.append(DtsToken("IDENT", source[start_i:i], line, start_col))
            continue

        # Single-char punctuator
        if ch in DTS_PUNCTUATORS:
            tokens.append(DtsToken("PUNCT", ch, line, col))
            i += 1
            col += 1
            continue

        raise DtsSyntaxError(f"Unexpected character {ch!r} at {line}:{col}")

    tokens.append(DtsToken("EOF", "", line, col))
    return tokens


class _DtsParser:
    """Recursive-descent parser for the TypeScript `.d.ts` subset emitted by this generator."""

    def __init__(self, tokens: list[DtsToken]) -> None:
        self.tokens = tokens
        self.pos = 0
        self.consts: dict[str, DtsConstDecl] = {}
        self.functions: dict[str, list[DtsFuncDecl]] = {}
        self.interfaces: dict[str, DtsInterfaceDecl] = {}
        self.type_aliases: dict[str, DtsTypeAliasDecl] = {}
        self.referenced_types: set[str] = set()

    def _peek(self, offset: int = 0) -> DtsToken:
        idx = self.pos + offset
        if idx >= len(self.tokens):
            return self.tokens[-1]
        return self.tokens[idx]

    def _advance(self) -> DtsToken:
        tok = self._peek()
        if self.pos < len(self.tokens) - 1:
            self.pos += 1
        return tok

    def _expect(self, kind: str, value: str | None = None) -> DtsToken:
        tok = self._peek()
        if tok.kind != kind or (value is not None and tok.value != value):
            expected = f"{kind} {value!r}" if value is not None else kind
            raise DtsSyntaxError(f"Expected {expected}, got {tok.kind} {tok.value!r} at {tok.line}:{tok.col}")
        return self._advance()

    def _expect_binding_ident(self) -> DtsToken:
        tok = self._expect("IDENT")
        if tok.value in JS_RESERVED_KEYWORDS:
            raise DtsSyntaxError(
                f"Reserved keyword {tok.value!r} cannot be used as a binding identifier at {tok.line}:{tok.col}"
            )
        return tok

    def parse_program(self) -> DtsProgram:
        """Parse all top-level ambient declarations until EOF."""
        while self._peek().kind != "EOF":
            tok = self._peek()
            if tok.kind == "IDENT" and tok.value == "declare":
                self._advance()
                nxt = self._peek()
                if nxt.kind == "IDENT" and nxt.value == "const":
                    self._parse_declare_const()
                elif nxt.kind == "IDENT" and nxt.value == "function":
                    self._parse_declare_function()
                else:
                    raise DtsSyntaxError(
                        f"Expected 'const' or 'function' after 'declare', got {nxt.value!r} at {nxt.line}:{nxt.col}"
                    )
            elif tok.kind == "IDENT" and tok.value == "interface":
                self._parse_interface()
            elif tok.kind == "IDENT" and tok.value == "type":
                self._parse_type_alias()
            else:
                raise DtsSyntaxError(
                    f"Unexpected top-level token {tok.kind} {tok.value!r} at {tok.line}:{tok.col}"
                )

        return DtsProgram(
            consts=self.consts,
            functions=self.functions,
            interfaces=self.interfaces,
            type_aliases=self.type_aliases,
            referenced_types=self.referenced_types,
        )

    def _parse_declare_const(self) -> None:
        self._expect("IDENT", "const")
        name_tok = self._expect_binding_ident()
        self._expect("PUNCT", ":")
        type_expr = self._parse_type()
        self._expect("PUNCT", ";")
        if name_tok.value in self.consts or name_tok.value in self.functions:
            raise DtsSyntaxError(f"Duplicate value declaration {name_tok.value!r} at {name_tok.line}:{name_tok.col}")
        self.consts[name_tok.value] = DtsConstDecl(name=name_tok.value, type_expr=type_expr)

    def _parse_declare_function(self) -> None:
        self._expect("IDENT", "function")
        name_tok = self._expect_binding_ident()
        params = self._parse_param_list()
        self._expect("PUNCT", ":")
        return_type = self._parse_type()
        self._expect("PUNCT", ";")
        if name_tok.value in self.consts:
            raise DtsSyntaxError(f"Duplicate value declaration {name_tok.value!r} at {name_tok.line}:{name_tok.col}")
        self.functions.setdefault(name_tok.value, []).append(
            DtsFuncDecl(name=name_tok.value, params=params, return_type=return_type)
        )

    def _parse_type_alias(self) -> None:
        self._expect("IDENT", "type")
        name_tok = self._expect_binding_ident()
        self._expect("PUNCT", "=")
        type_expr = self._parse_type()
        self._expect("PUNCT", ";")
        if name_tok.value in self.type_aliases or name_tok.value in self.interfaces:
            raise DtsSyntaxError(f"Duplicate type declaration {name_tok.value!r} at {name_tok.line}:{name_tok.col}")
        self.type_aliases[name_tok.value] = DtsTypeAliasDecl(name=name_tok.value, type_expr=type_expr)

    def _parse_interface(self) -> None:
        self._expect("IDENT", "interface")
        name_tok = self._expect_binding_ident()
        self._expect("PUNCT", "{")
        properties: list[DtsPropertyMember] = []
        indexes: list[DtsIndexMember] = []
        methods: list[DtsMethodMember] = []
        seen_props: set[str] = set()

        while not (self._peek().kind == "PUNCT" and self._peek().value == "}"):
            if self._peek().kind == "EOF":
                raise DtsSyntaxError(f"Unterminated interface {name_tok.value!r} starting at {name_tok.line}:{name_tok.col}")
            readonly = False
            if self._peek().kind == "IDENT" and self._peek().value == "readonly":
                nxt = self._peek(1)
                if nxt.kind in ("IDENT", "STRING") or (nxt.kind == "PUNCT" and nxt.value == "["):
                    self._advance()
                    readonly = True

            # Index signature: `[key: string]: T;`
            if self._peek().kind == "PUNCT" and self._peek().value == "[":
                self._advance()
                key_tok = self._expect_binding_ident()
                self._expect("PUNCT", ":")
                key_type_tok = self._expect("IDENT")
                if key_type_tok.value not in ("string", "number", "symbol"):
                    raise DtsSyntaxError(
                        f"Invalid index signature key type {key_type_tok.value!r} at {key_type_tok.line}:{key_type_tok.col}"
                    )
                self._expect("PUNCT", "]")
                self._expect("PUNCT", ":")
                val_type = self._parse_type()
                self._expect("PUNCT", ";")
                indexes.append(
                    DtsIndexMember(
                        key_name=key_tok.value,
                        key_type=key_type_tok.value,
                        value_type=val_type,
                        readonly=readonly,
                    )
                )
                continue

            # Property or method signature
            member_tok = self._peek()
            if member_tok.kind == "IDENT":
                self._advance()
                member_name = member_tok.value
                quoted = False
            elif member_tok.kind == "STRING":
                self._advance()
                member_name = json.loads(member_tok.value)
                quoted = True
            else:
                raise DtsSyntaxError(
                    f"Expected interface member name, got {member_tok.kind} {member_tok.value!r} "
                    f"at {member_tok.line}:{member_tok.col}"
                )

            optional = False
            if self._peek().kind == "PUNCT" and self._peek().value == "?":
                self._advance()
                optional = True

            if self._peek().kind == "PUNCT" and self._peek().value == "(":
                if readonly:
                    raise DtsSyntaxError(
                        f"'readonly' modifier is not allowed on method {member_name!r} "
                        f"at {member_tok.line}:{member_tok.col}"
                    )
                if not quoted and member_name == "new":
                    raise DtsSyntaxError(
                        f"Unquoted 'new(...)' in interface {name_tok.value!r} is a TypeScript construct signature, "
                        f'not a method named "new" (use `"new"(...)`) at {member_tok.line}:{member_tok.col}'
                    )
                params = self._parse_param_list()
                self._expect("PUNCT", ":")
                return_type = self._parse_type()
                self._expect("PUNCT", ";")
                methods.append(
                    DtsMethodMember(
                        name=member_name,
                        quoted=quoted,
                        optional=optional,
                        params=params,
                        return_type=return_type,
                    )
                )
            else:
                self._expect("PUNCT", ":")
                prop_type = self._parse_type()
                self._expect("PUNCT", ";")
                if member_name in seen_props:
                    raise DtsSyntaxError(
                        f"Duplicate property {member_name!r} in interface {name_tok.value!r} "
                        f"at {member_tok.line}:{member_tok.col}"
                    )
                seen_props.add(member_name)
                properties.append(
                    DtsPropertyMember(
                        name=member_name,
                        quoted=quoted,
                        readonly=readonly,
                        optional=optional,
                        type_expr=prop_type,
                    )
                )

        self._expect("PUNCT", "}")
        if name_tok.value in self.interfaces or name_tok.value in self.type_aliases:
            raise DtsSyntaxError(f"Duplicate type declaration {name_tok.value!r} at {name_tok.line}:{name_tok.col}")
        self.interfaces[name_tok.value] = DtsInterfaceDecl(
            name=name_tok.value,
            properties=tuple(properties),
            indexes=tuple(indexes),
            methods=tuple(methods),
        )

    def _parse_param_list(self) -> tuple[DtsParam, ...]:
        self._expect("PUNCT", "(")
        params: list[DtsParam] = []
        seen: set[str] = set()
        if not (self._peek().kind == "PUNCT" and self._peek().value == ")"):
            while True:
                p_tok = self._expect_binding_ident()
                if p_tok.value in seen:
                    raise DtsSyntaxError(f"Duplicate parameter {p_tok.value!r} at {p_tok.line}:{p_tok.col}")
                seen.add(p_tok.value)
                opt = False
                if self._peek().kind == "PUNCT" and self._peek().value == "?":
                    self._advance()
                    opt = True
                self._expect("PUNCT", ":")
                p_type = self._parse_type()
                params.append(DtsParam(name=p_tok.value, optional=opt, type_expr=p_type))
                if self._peek().kind == "PUNCT" and self._peek().value == ",":
                    self._advance()
                    continue
                break
        self._expect("PUNCT", ")")
        return tuple(params)

    def _parse_type(self) -> str:
        parts = [self._parse_array_type()]
        while self._peek().kind == "PUNCT" and self._peek().value == "|":
            self._advance()
            parts.append(self._parse_array_type())
        return " | ".join(parts)

    def _parse_array_type(self) -> str:
        base = self._parse_primary_type()
        while (
            self._peek().kind == "PUNCT"
            and self._peek().value == "["
            and self._peek(1).kind == "PUNCT"
            and self._peek(1).value == "]"
        ):
            self._advance()
            self._advance()
            base = f"{base}[]"
        return base

    def _parse_primary_type(self) -> str:
        tok = self._peek()

        # Parenthesized type: `(A | B)`
        if tok.kind == "PUNCT" and tok.value == "(":
            self._advance()
            inner = self._parse_type()
            self._expect("PUNCT", ")")
            return f"({inner})"

        # Tuple type: `[]` or `[T1, T2]`
        if tok.kind == "PUNCT" and tok.value == "[":
            self._advance()
            elems: list[str] = []
            if not (self._peek().kind == "PUNCT" and self._peek().value == "]"):
                while True:
                    elems.append(self._parse_type())
                    if self._peek().kind == "PUNCT" and self._peek().value == ",":
                        self._advance()
                        continue
                    break
            self._expect("PUNCT", "]")
            return f"[{', '.join(elems)}]"

        # String literal type
        if tok.kind == "STRING":
            self._advance()
            return tok.value

        # Numeric literal type (including negative numbers)
        if tok.kind == "NUMBER":
            self._advance()
            return tok.value
        if tok.kind == "PUNCT" and tok.value == "-":
            self._advance()
            num_tok = self._expect("NUMBER")
            return f"-{num_tok.value}"

        # Primitive / named / generic type
        if tok.kind == "IDENT":
            self._advance()
            if tok.value in DTS_PRIMITIVE_TYPES:
                return tok.value
            if tok.value in JS_RESERVED_KEYWORDS:
                raise DtsSyntaxError(
                    f"Reserved keyword {tok.value!r} cannot be used as a type name at {tok.line}:{tok.col}"
                )
            if self._peek().kind == "PUNCT" and self._peek().value == "<":
                if tok.value not in DTS_BUILTIN_GENERICS:
                    self.referenced_types.add(tok.value)
                self._advance()
                type_args: list[str] = []
                while True:
                    type_args.append(self._parse_type())
                    if self._peek().kind == "PUNCT" and self._peek().value == ",":
                        self._advance()
                        continue
                    break
                self._expect("PUNCT", ">")
                expected_arity = {"Record": 2, "Array": 1, "ReadonlyArray": 1}.get(tok.value)
                if expected_arity is not None and len(type_args) != expected_arity:
                    raise DtsSyntaxError(
                        f"Generic type {tok.value!r} expects {expected_arity} type argument(s), "
                        f"got {len(type_args)} at {tok.line}:{tok.col}"
                    )
                return f"{tok.value}<{', '.join(type_args)}>"
            if tok.value in DTS_BUILTIN_GENERICS:
                raise DtsSyntaxError(
                    f"Generic type {tok.value!r} requires type arguments at {tok.line}:{tok.col}"
                )
            self.referenced_types.add(tok.value)
            return tok.value

        raise DtsSyntaxError(f"Expected type expression, got {tok.kind} {tok.value!r} at {tok.line}:{tok.col}")


def parse_dts(source: str) -> DtsProgram:
    """Lex and parse a generated TypeScript `.d.ts` file, raising `DtsSyntaxError` on any syntax error."""
    tokens = tokenize_dts(source)
    return _DtsParser(tokens).parse_program()


def validate_dts(source: str) -> DtsProgram:
    """Parse a generated `.d.ts` file and verify all referenced types resolve to declared symbols."""
    program = parse_dts(source)
    declared = set(program.interfaces) | set(program.type_aliases)
    unresolved = sorted(program.referenced_types - declared)
    if unresolved:
        raise DtsSyntaxError(f"Unresolved type references in .d.ts: {unresolved}")
    return program


# ---------------------------------------------------------------------------
# Deterministic generator
# ---------------------------------------------------------------------------


class InterfaceGenerator:
    """Deterministic generator from `command-contracts.json` to TypeScript `.d.ts`."""

    def __init__(self, contracts: dict[str, Any]) -> None:
        """Initialize generator state for one parsed contract snapshot."""
        self.contracts = contracts
        self.interfaces: dict[str, InterfaceSpec] = {}
        self.type_aliases: dict[str, TypeAliasSpec] = {}
        self._reserved_type_names: set[str] = set(RESERVED_TOP_LEVEL_SYMBOLS) | set(DTS_BUILTIN_GENERICS)
        self._active_refs: dict[str, str] = {}
        self._current_schema_root: dict[str, Any] = {}

    def generate(self) -> str:
        """Validate the contract snapshot and render the complete `.d.ts` declaration file."""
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

        # First pass: validate command IDs and reserve all namespace interface names so no
        # generated payload/params interface can collide with a namespace interface.
        root_ns = NamespaceNode(path=())
        validated_entries: list[tuple[str, str, list[str], dict[str, Any]]] = []
        for cmd_id, section, entry in all_entries:
            if not isinstance(entry, dict):
                raise ValueError(f"{section}.{cmd_id}: entry must be an object")
            parts = cmd_id.split(".")
            if not parts or not is_valid_js_binding_ident(parts[0]):
                raise ValueError(
                    f"{section}.{cmd_id}: top-level command/namespace segment must be a valid non-keyword JS identifier"
                )
            if any(not is_valid_js_ident(part) for part in parts[1:]):
                raise ValueError(f"{section}.{cmd_id}: command ID segments must be valid JS identifiers")
            if parts[0] in RESERVED_TOP_LEVEL_SYMBOLS:
                raise ValueError(f"{section}.{cmd_id}: top-level namespace collides with reserved declaration symbol")

            node = root_ns
            for seg in parts[:-1]:
                if seg in node.commands:
                    raise ValueError(
                        f"Command ID {'.'.join((*node.path, seg))!r} collides with namespace prefix of {cmd_id!r}"
                    )
                node = node.children.setdefault(seg, NamespaceNode(path=(*node.path, seg)))
                self._reserved_type_names.add(self._namespace_interface_name(node.path))
            leaf = parts[-1]
            if leaf in node.children or leaf in node.commands:
                raise ValueError(f"Command ID {cmd_id!r} collides with another command or namespace")
            # Reserve leaf slot for collision detection across subsequent entries.
            node.commands[leaf] = CommandSpec(
                command_id=cmd_id,
                section=section,
                scope=None,
                params_type=None,
                params_optional=True,
                result_type="CommandResult",
            )
            validated_entries.append((cmd_id, section, parts, entry))

        # Second pass: build typed options/result specs for every command in sorted order.
        for cmd_id, section, parts, entry in validated_entries:
            spec = self._build_command(cmd_id, section, entry)
            node = root_ns
            for seg in parts[:-1]:
                node = node.children[seg]
            node.commands[parts[-1]] = spec

        output = self._render(api_version, root_ns, len(commands_map), len(window_map))
        # Validate syntactically and check type-reference closure so broken `.d.ts` can never be emitted.
        validate_dts(output)
        return output

    def _is_type_name_taken(self, name: str) -> bool:
        return name in self.interfaces or name in self.type_aliases or name in self._reserved_type_names

    def _allocate_type_name(self, base_name: str) -> str:
        """Allocate a unique deterministic TypeScript interface/type name."""
        if not self._is_type_name_taken(base_name):
            return base_name
        index = 2
        while self._is_type_name_taken(f"{base_name}{index}"):
            index += 1
        return f"{base_name}{index}"

    def _resolve_ref(self, ref: str) -> Any:
        """Resolve a local JSON Pointer `$ref` against the active command schema or root contracts."""
        try:
            return resolve_json_pointer(self._current_schema_root, ref)
        except KeyError:
            return resolve_json_pointer(self.contracts, ref)

    def _build_command(self, cmd_id: str, section: str, entry: dict[str, Any]) -> CommandSpec:
        """Build the single typed options parameter and result type for one command entry."""
        params = entry.get("params")
        if not isinstance(params, dict):
            raise ValueError(f"{section}.{cmd_id}: `params` must be an object schema")
        scope = entry.get("scope")
        if scope is not None and not isinstance(scope, str):
            raise ValueError(f"{section}.{cmd_id}: `scope` must be a string if present")

        self._current_schema_root = params
        cmd_prefix = [pascal_case(seg) for seg in cmd_id.split(".")]
        params_type_name = "".join([*cmd_prefix, "Params"])

        top_props = params.get("properties", {})
        if not isinstance(top_props, dict):
            raise ValueError(f"{section}.{cmd_id}: `params.properties` must be an object")

        top_notes = self._summarize_object_constraints(params)
        params_type: str | None
        params_optional: bool

        branch_kw = (
            "oneOf"
            if isinstance(params.get("oneOf"), list)
            else "anyOf"
            if isinstance(params.get("anyOf"), list)
            else None
        )
        if branch_kw is not None:
            branches = params[branch_kw]
            if top_props:
                base_required = set(params.get("required", [])) if isinstance(params.get("required"), list) else set()
                merged_branches: list[tuple[dict[str, Any], str | None]] = []
                for branch in branches:
                    if not isinstance(branch, dict):
                        continue
                    merged = merge_object_branch(params, branch)
                    suffix = suggest_variant_suffix(branch, base_required=base_required)
                    merged_branches.append((merged, suffix))

                raw_specs: list[tuple[InterfaceSpec, str | None]] = []
                seen_structs: set[tuple[Any, ...]] = set()
                for merged, suffix in merged_branches:
                    spec = self._build_interface_spec(merged, cmd_prefix)
                    key = spec.structural_key()
                    if key not in seen_structs:
                        seen_structs.add(key)
                        raw_specs.append((spec, suffix))

                if len(raw_specs) == 1:
                    only_spec = raw_specs[0][0]
                    params_type = self._register_interface(only_spec, params_type_name)
                    params_optional = not any(f.required for f in only_spec.fields)
                elif raw_specs:
                    suffixes = self._disambiguate_suffixes([s for _, s in raw_specs])
                    member_names: list[str] = []
                    for (spec, _), suffix in zip(raw_specs, suffixes):
                        member_names.append(self._register_interface(spec, f"{params_type_name}{suffix}"))
                    union_expr = make_union(member_names)
                    params_type = self._register_type_alias(params_type_name, union_expr, notes=top_notes)
                    params_optional = any(not any(f.required for f in spec.fields) for spec, _ in raw_specs)
                else:
                    params_type = None
                    params_optional = True
            else:
                union_expr = self._map_union_branches(params, branch_kw, [*cmd_prefix, "Params"], "object")
                if len(split_union_parts(union_expr)) > 1:
                    params_type = self._register_type_alias(params_type_name, union_expr, notes=top_notes)
                else:
                    params_type = union_expr
                params_optional = self._union_accepts_empty_object(branches)
        else:
            collected_props, _, has_structured = self._collect_object_properties(params)
            addl = params.get("additionalProperties")
            if has_structured:
                spec = self._build_interface_spec(params, cmd_prefix)
                params_type = self._register_interface(spec, params_type_name)
                params_optional = not any(f.required for f in spec.fields)
            elif addl is False:
                # Closed empty object: command takes no parameters (`edit.undo()`).
                params_type = None
                params_optional = True
            elif isinstance(addl, dict):
                val_type = self._map_schema(addl, [*cmd_prefix, "Value"])
                params_type = f"Record<string, {val_type}>"
                params_optional = True
            else:
                params_type = "Record<string, unknown>"
                params_optional = True

        # Support optional per-command `result` schemas when present in a contract.
        result_schema = entry.get("result")
        if isinstance(result_schema, dict):
            self._current_schema_root = result_schema
            result_type = self._map_schema(result_schema, [*cmd_prefix, "Result"])
        else:
            result_type = "CommandResult"

        return CommandSpec(
            command_id=cmd_id,
            section=section,
            scope=scope,
            params_type=params_type,
            params_optional=params_optional,
            result_type=result_type,
            notes=top_notes if params_type is None else [],
        )

    def _union_accepts_empty_object(self, branches: list[Any]) -> bool:
        """Return True if at least one `oneOf`/`anyOf` branch has no required properties."""
        for branch in branches:
            if not isinstance(branch, dict):
                continue
            _, req, _ = self._collect_object_properties(branch)
            if not req:
                return True
        return False

    def _summarize_object_constraints(self, schema: dict[str, Any]) -> list[str]:
        """Summarize cross-field JSON Schema constraints not expressible in static types."""
        notes: list[str] = []
        dep_req = schema.get("dependentRequired")
        if isinstance(dep_req, dict) and dep_req:
            parts = []
            for trigger in sorted(dep_req):
                targets = dep_req[trigger]
                if isinstance(targets, list) and targets:
                    req_names = [f"`{t}`" for t in sorted(targets)]
                    parts.append(f"`{trigger}` requires {', '.join(req_names)}")
            if parts:
                notes.append("Dependent required: " + "; ".join(parts) + ".")
        return notes

    def _map_schema(self, schema: Any, path_parts: list[str], inherited_type: Any = None) -> str:
        """Map any JSON Schema node into a TypeScript `.d.ts` type expression."""
        if schema is True:
            return "unknown"
        if schema is False:
            return "never"
        if not isinstance(schema, dict):
            return "unknown"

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
                return "never"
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
                        return "never"
                    if all(is_object_only_schema(b) for b in compatible):
                        # Object-only refinements (e.g. `{"required": ["a"]}`) are vacuous for
                        # non-object values; fall through to step 6 for the primitive/array type.
                        break
                return self._map_union_branches(schema, union_kw, path_parts, schema_type)

        # 6. Explicit or inferred primitive / container types.
        if schema_type == "string":
            return "string"
        if schema_type in ("integer", "number"):
            return "number"
        if schema_type == "boolean":
            return "boolean"
        if schema_type == "null":
            return "null"
        if schema_type == "array" or "items" in schema or "prefixItems" in schema:
            return self._map_array(schema, path_parts)
        if (
            schema_type == "object"
            or "properties" in schema
            or "additionalProperties" in schema
            or "allOf" in schema
        ):
            return self._map_object_or_allof(schema, path_parts, schema_type)

        return "unknown"

    def _map_const(self, value: Any) -> str:
        """Map a JSON Schema `const` value."""
        if value is None:
            return "null"
        lit = format_scalar_literal(value)
        if lit is not None:
            return lit
        if isinstance(value, float):
            return "number"
        if isinstance(value, list):
            return "unknown[]"
        if isinstance(value, dict):
            return "Record<string, unknown>"
        return "unknown"

    def _map_enum(self, values: list[Any]) -> str:
        """Map a JSON Schema `enum` list into sorted TypeScript literal union types."""
        if not values:
            return "never"
        has_null = False
        literal_seen: dict[tuple[type, Any], Any] = {}
        fallback_types: list[str] = []
        for item in values:
            if item is None:
                has_null = True
            elif isinstance(item, (bool, int, str)):
                literal_seen[(type(item), item)] = item
            elif isinstance(item, float):
                if math.isfinite(item):
                    literal_seen[(float, item)] = item
                else:
                    fallback_types.append("number")
            elif isinstance(item, list):
                fallback_types.append("unknown[]")
            elif isinstance(item, dict):
                fallback_types.append("Record<string, unknown>")
            else:
                fallback_types.append("unknown")

        parts: list[str] = []
        if literal_seen:
            ordered = sorted(literal_seen.values(), key=literal_sort_key)
            for v in ordered:
                lit = format_scalar_literal(v)
                if lit is not None:
                    parts.append(lit)
        parts.extend(fallback_types)
        if has_null:
            parts.append("null")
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
                    return "[]"
                return f"[{', '.join(elem_types)}]"
            if isinstance(tail, dict):
                tail_type = self._map_schema(tail, [*path_parts, "Item"])
                return format_array_type(make_union([*elem_types, tail_type]))
            return format_array_type(make_union([*elem_types, "unknown"]))

        if isinstance(items, dict):
            item_type = self._map_schema(items, [*path_parts, "Item"])
            return format_array_type(item_type)
        if items is False:
            return "[]"
        return "unknown[]"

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
            return "never"

        # Case A: Outer schema is an object (or untyped) with `properties` refined by `oneOf`/`anyOf`.
        if outer_type in (None, "object") and isinstance(schema.get("properties"), dict) and schema["properties"]:
            base_required = set(schema.get("required", [])) if isinstance(schema.get("required"), list) else set()
            merged_branches: list[tuple[dict[str, Any], str | None]] = []
            non_object_types: list[str] = []
            for branch in branches:
                if not isinstance(branch, dict):
                    if branch is True:
                        non_object_types.append("unknown")
                    continue
                if outer_type is None and not branch_compatible_with_type(branch, "object"):
                    non_object_types.append(self._map_schema(branch, path_parts))
                    continue
                merged = merge_object_branch(schema, branch)
                suffix = suggest_variant_suffix(branch, base_required=base_required)
                merged_branches.append((merged, suffix))

            # Build specs and deduplicate structurally identical branches.
            raw_specs: list[tuple[InterfaceSpec, str | None]] = []
            seen_structs: set[tuple[Any, ...]] = set()
            for merged, suffix in merged_branches:
                spec = self._build_interface_spec(merged, path_parts)
                key = spec.structural_key()
                if key not in seen_structs:
                    seen_structs.add(key)
                    raw_specs.append((spec, suffix))

            member_types = list(non_object_types)
            if len(raw_specs) == 1:
                only_spec = raw_specs[0][0]
                member_types.append(self._register_interface(only_spec, "".join(path_parts)))
            elif raw_specs:
                suffixes = self._disambiguate_suffixes([s for _, s in raw_specs])
                for (spec, _), suffix in zip(raw_specs, suffixes):
                    member_types.append(self._register_interface(spec, "".join([*path_parts, suffix])))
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
        """Return True if a schema will emit a named TypeScript `interface`."""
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
        _, _, has_structured = self._collect_object_properties(schema)
        addl = schema.get("additionalProperties")

        if has_structured or (schema_type == "object" and isinstance(schema.get("properties"), dict) and addl is False):
            spec = self._build_interface_spec(schema, path_parts)
            return self._register_interface(spec, "".join(path_parts))

        if isinstance(addl, dict):
            val_type = self._map_schema(addl, [*path_parts, "Value"])
            return f"Record<string, {val_type}>"

        if schema_type == "object" or "additionalProperties" in schema:
            return "Record<string, unknown>"

        # Non-object `allOf` (e.g., composed primitive constraints).
        all_of = schema.get("allOf")
        if isinstance(all_of, list) and all_of:
            mapped = [
                self._map_schema(sub, path_parts)
                for sub in all_of
                if isinstance(sub, dict) and "if" not in sub and "not" not in sub
            ]
            non_unknown = [t for t in mapped if t != "unknown"]
            if len(non_unknown) == 1:
                return non_unknown[0]
            if non_unknown:
                return make_union(non_unknown)

        return "unknown"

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

    def _build_interface_spec(self, schema: dict[str, Any], path_parts: list[str]) -> InterfaceSpec:
        """Construct an `InterfaceSpec` (without registering its final name yet)."""
        props, req, _ = self._collect_object_properties(schema)
        fields_list: list[FieldSpec] = []
        for prop_name in sorted(props):
            prop_schema = props[prop_name]
            prop_type = self._map_schema(prop_schema, [*path_parts, pascal_case(prop_name)])
            is_req = prop_name in req
            default_expr: str | None = None
            if not is_req and isinstance(prop_schema, dict) and "default" in prop_schema:
                default_expr = format_default_value(prop_schema["default"])
            fields_list.append(
                FieldSpec(
                    name=prop_name,
                    type_expr=prop_type,
                    required=is_req,
                    default_expr=default_expr,
                )
            )

        addl = schema.get("additionalProperties")
        open_additional: str | None = None
        if addl is True or addl is None:
            if addl is True or "additionalProperties" not in schema:
                open_additional = "unknown"
        elif isinstance(addl, dict):
            open_additional = self._map_schema(addl, [*path_parts, "Extra"])

        notes = self._summarize_object_constraints(schema)
        return InterfaceSpec(
            name="",
            fields=fields_list,
            open_additional=open_additional,
            notes=notes,
        )

    def _register_interface(self, spec: InterfaceSpec, preferred_name: str) -> str:
        """Register an `InterfaceSpec` under a unique deterministic name and return that name."""
        existing = self.interfaces.get(preferred_name)
        if existing is not None and existing.structural_key() == spec.structural_key():
            return preferred_name
        name = self._allocate_type_name(preferred_name)
        spec.name = name
        self.interfaces[name] = spec
        return name

    def _register_type_alias(
        self,
        preferred_name: str,
        type_expr: str,
        notes: list[str] | None = None,
    ) -> str:
        """Register a `TypeAliasSpec` under a unique deterministic name and return that name."""
        note_list = list(notes) if notes else []
        existing = self.type_aliases.get(preferred_name)
        if existing is not None and existing.type_expr == type_expr and existing.notes == note_list:
            return preferred_name
        name = self._allocate_type_name(preferred_name)
        self.type_aliases[name] = TypeAliasSpec(name=name, type_expr=type_expr, notes=note_list)
        return name

    def _render(
        self,
        api_version: int,
        root_ns: NamespaceNode,
        num_commands: int,
        num_window_commands: int,
    ) -> str:
        """Render the complete, deterministically sorted `.d.ts` declaration file."""
        lines: list[str] = [
            "// DO NOT EDIT: generated from docs/schemas/command-contracts.json",
            "// Regenerate with: python3 scripts/generate_command_interface.py --write",
            "//",
            "// Canonical typed command interface for PCBcraft JavaScript script mode.",
            f"// Source contract: command_api_version={api_version} "
            f"({num_commands} commands, {num_window_commands} window_commands).",
            "//",
            "// Calling conventions:",
            "// - Each command is exposed under its exact dot-separated namespace",
            "//   (for example `pcb.add_via({ ... })`, `schematic.draw_wire({ ... })`, `edit.undo()`, `ui.drag({ ... })`).",
            "// - Each command with parameters takes ONE typed options object matching JSON object semantics;",
            "//   commands whose options are all optional may also be called with no arguments.",
            "// - Optional properties use `?:` and may be omitted; `| null` is emitted only when the",
            "//   JSON Schema explicitly accepts `null`.",
            "// - Property names that are not valid JavaScript identifiers are double-quoted.",
            "",
            f"declare const COMMAND_API_VERSION: {api_version};",
            "",
            "/** JSON object returned by commands without a dedicated result schema. */",
            "interface CommandResult {",
            "    [key: string]: unknown;",
            "}",
        ]

        # 1. Emit all generated interfaces and type aliases in deterministic alphabetical order.
        all_type_names = sorted(set(self.interfaces) | set(self.type_aliases))
        for name in all_type_names:
            lines.append("")
            if name in self.interfaces:
                lines.extend(self._render_interface(self.interfaces[name]))
            else:
                lines.extend(self._render_type_alias(self.type_aliases[name]))

        # 2. Emit namespace interfaces in deterministic sorted order.
        ns_nodes = self._collect_namespaces(root_ns)
        for ns in ns_nodes:
            lines.append("")
            lines.extend(self._render_namespace_interface(ns))

        # 3. Emit any top-level (non-namespaced) functions if present.
        for func_name in sorted(root_ns.commands):
            lines.append("")
            lines.extend(self._render_top_level_function(func_name, root_ns.commands[func_name]))

        # 4. Emit top-level global namespace bindings sorted alphabetically.
        if root_ns.children:
            lines.append("")
            for ns_name in sorted(root_ns.children):
                iface_name = self._namespace_interface_name((ns_name,))
                lines.append(f"declare const {ns_name}: {iface_name};")

        lines.append("")
        return "\n".join(lines)

    def _render_interface(self, spec: InterfaceSpec) -> list[str]:
        """Render one TypeScript `interface` declaration."""
        doc_parts: list[str] = []
        if spec.open_additional is not None:
            if spec.open_additional == "unknown":
                doc_parts.append("Allows additional properties.")
            else:
                doc_parts.append(f"Allows additional properties of type `{spec.open_additional}`.")
        doc_parts.extend(spec.notes)

        out: list[str] = []
        if doc_parts:
            out.append(format_jsdoc(" ".join(doc_parts)))
        out.append(f"interface {spec.name} {{")

        if spec.open_additional is not None:
            if spec.open_additional == "unknown":
                index_type = "unknown"
            else:
                # Ensure the index signature is assignable from every declared property (TS2411).
                members = [spec.open_additional, *(f.type_expr for f in spec.fields)]
                if any(not f.required for f in spec.fields):
                    members.append("undefined")
                index_type = make_union(members)
            out.append(f"    [key: string]: {index_type};")

        for f in spec.fields:
            if f.default_expr is not None:
                out.append(format_jsdoc(f"@default {f.default_expr}", indent="    "))
            prop = format_property_name(f.name)
            opt = "" if f.required else "?"
            out.append(f"    {prop}{opt}: {f.type_expr};")

        out.append("}")
        return out

    def _render_type_alias(self, spec: TypeAliasSpec) -> list[str]:
        """Render one TypeScript `type` alias declaration."""
        out: list[str] = []
        if spec.notes:
            out.append(format_jsdoc(" ".join(spec.notes)))
        out.append(f"type {spec.name} = {spec.type_expr};")
        return out

    def _namespace_interface_name(self, path: tuple[str, ...]) -> str:
        """Format the TypeScript interface name for a command namespace path."""
        return "".join(pascal_case(seg) for seg in path) + "Namespace"

    def _collect_namespaces(self, root_ns: NamespaceNode) -> list[NamespaceNode]:
        """Collect all namespace nodes in deterministic sorted order."""
        collected: list[NamespaceNode] = []

        def visit(node: NamespaceNode) -> None:
            for name in sorted(node.children):
                child = node.children[name]
                visit(child)
                collected.append(child)

        visit(root_ns)
        collected.sort(key=lambda n: n.path)
        return collected

    def _render_namespace_interface(self, node: NamespaceNode) -> list[str]:
        """Render one namespace interface with its nested child namespaces and command methods."""
        iface_name = self._namespace_interface_name(node.path)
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

        out: list[str] = [format_jsdoc(doc), f"interface {iface_name} {{"]
        for child_name in sorted(node.children):
            child_iface = self._namespace_interface_name(node.children[child_name].path)
            prop = format_property_name(child_name)
            out.append(f"    readonly {prop}: {child_iface};")

        mixed = len(sections) > 1
        for method_name in sorted(node.commands):
            out.extend(
                self._render_command_member(
                    method_name,
                    node.commands[method_name],
                    indent="    ",
                    note_section=mixed,
                )
            )
        out.append("}")
        return out

    def _command_doc(self, spec: CommandSpec, *, note_section: bool) -> str | None:
        """Build an optional JSDoc comment for a command signature."""
        doc_parts: list[str] = []
        if note_section:
            if spec.section == "window_commands":
                scope_s = f" (scope: `{spec.scope}`)" if spec.scope else ""
                doc_parts.append(f"Window command `{spec.command_id}`{scope_s}.")
            else:
                doc_parts.append(f"Project command `{spec.command_id}`.")
        doc_parts.extend(spec.notes)
        return " ".join(doc_parts) if doc_parts else None

    def _render_command_member(
        self,
        method_name: str,
        spec: CommandSpec,
        *,
        indent: str,
        note_section: bool = False,
    ) -> list[str]:
        """Render one command method signature inside a namespace interface."""
        out: list[str] = []
        doc = self._command_doc(spec, note_section=note_section)
        if doc:
            out.append(format_jsdoc(doc, indent=indent))
        rendered_name = format_method_name(method_name)
        if spec.params_type is None:
            out.append(f"{indent}{rendered_name}(): {spec.result_type};")
        else:
            opt = "?" if spec.params_optional else ""
            out.append(f"{indent}{rendered_name}(options{opt}: {spec.params_type}): {spec.result_type};")
        return out

    def _render_top_level_function(self, func_name: str, spec: CommandSpec) -> list[str]:
        """Render one top-level (non-namespaced) ambient `declare function`."""
        out: list[str] = []
        doc = self._command_doc(spec, note_section=False)
        if doc:
            out.append(format_jsdoc(doc))
        if spec.params_type is None:
            out.append(f"declare function {func_name}(): {spec.result_type};")
        else:
            opt = "?" if spec.params_optional else ""
            out.append(f"declare function {func_name}(options{opt}: {spec.params_type}): {spec.result_type};")
        return out


def generate_interface(contracts: dict[str, Any]) -> str:
    """Generate the canonical `.d.ts` declaration text from parsed `command-contracts.json` data."""
    return InterfaceGenerator(contracts).generate()


def generate_interface_from_path(input_path: Path = DEFAULT_INPUT) -> str:
    """Load `input_path` and generate the canonical `.d.ts` declaration text."""
    return generate_interface(load_contracts(input_path))


def diff_interface(expected: str, actual: str, path_label: str) -> str:
    """Return a unified diff between committed (`actual`) and regenerated (`expected`) declarations."""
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
        help="Path to generated .d.ts interface (default: docs/schemas/pcbcraft_commands.d.ts)",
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
