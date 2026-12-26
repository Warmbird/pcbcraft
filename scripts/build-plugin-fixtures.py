#!/usr/bin/env python3
"""Reproducibly build PCBCraft's original WebAssembly Component Model plugin fixtures.

Usage:
    python3 scripts/build-plugin-fixtures.py          # write fixtures/plugins/*
    python3 scripts/build-plugin-fixtures.py --check  # verify committed files match byte-for-byte

    python3 scripts/build-plugin-fixtures.py --rust DIR  # Rust proof for the three native suites

The Rust variant needs rustc (edition 2024, 1.88+) and the wasm32-unknown-unknown target.
The checked-in bytecode controls need only the Python 3 standard library.
"""

from __future__ import annotations

import hashlib
import json
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FIXTURES_DIR = ROOT / "fixtures" / "plugins"


def uleb(value: int) -> bytes:
    if value < 0:
        raise ValueError(f"unsigned LEB128 cannot encode {value}")
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def sleb(value: int) -> bytes:
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if (value == 0 and (byte & 0x40) == 0) or (value == -1 and (byte & 0x40) != 0):
            out.append(byte)
            return bytes(out)
        out.append(byte | 0x80)


def core_name(text: str) -> bytes:
    raw = text.encode("utf-8")
    return uleb(len(raw)) + raw


def kebab_name(text: str) -> bytes:
    # Component Model Binary Format: nameattributes ::= 0x00 len:<u32> utf8
    return b"\x00" + core_name(text)


def iface_name(text: str) -> bytes:
    # Component Model Binary Format: interface names use tag 0x00 or 0x01; 0x00 is universal in
    # Component Model v0x0d and accepted by wasmparser/wasmtime for both kebab and interface names.
    return b"\x00" + core_name(text)


def vec(items: list[bytes]) -> bytes:
    return uleb(len(items)) + b"".join(items)


def section(section_id: int, payload: bytes) -> bytes:
    return bytes([section_id]) + uleb(len(payload)) + payload


# ---------------------------------------------------------------------------
# Core WebAssembly 1.0 module builder helpers
# ---------------------------------------------------------------------------

VAL_I32 = 0x7F
VAL_F32 = 0x7D


def core_func_type(params: list[int], results: list[int]) -> bytes:
    return b"\x60" + uleb(len(params)) + bytes(params) + uleb(len(results)) + bytes(results)


def core_func_body(locals_spec: list[tuple[int, int]], body: bytes) -> bytes:
    encoded = bytearray()
    encoded += uleb(len(locals_spec))
    for count, valtype in locals_spec:
        encoded += uleb(count) + bytes([valtype])
    encoded += body
    encoded.append(0x0B)  # end
    return uleb(len(encoded)) + bytes(encoded)


def build_memory_module(heap_start: int = 4096, reuse_reply: bool = False) -> bytes:
    """Core module 0: owns 1 page linear memory and a safe bump-allocating cabi_realloc."""
    # Type 0: (param i32 i32 i32 i32) (result i32)
    type_sec = section(1, vec([core_func_type([VAL_I32, VAL_I32, VAL_I32, VAL_I32], [VAL_I32])]))
    func_sec = section(3, vec([uleb(0)]))
    # Memory 0: min 1 page (64 KiB)
    mem_sec = section(5, vec([b"\x00" + uleb(1)]))
    # Start lowering after the logic module's stack and static data.
    global_sec = section(6, vec([bytes([VAL_I32, 0x01, 0x41]) + sleb(heap_start) + b"\x0B"]))
    export_sec = section(
        7,
        vec(
            [
                core_name("memory") + b"\x02" + uleb(0),
                core_name("cabi_realloc") + b"\x00" + uleb(0),
            ]
        ),
    )

    # cabi_realloc(old_ptr:0, old_size:1, align:2, new_size:3) -> ptr:i32
    # local 4 = ptr, local 5 = end, local 6 = needed_pages
    code = bytearray()
    if reuse_reply:
        # The benchmark guest frees the last lowered JSON string before its next call.
        # Rewind only if old_ptr != 0, new_size == 0 and old_ptr + old_size == heap.
        code += b"\x20\x00\x45\x45\x20\x03\x45\x71"
        code += b"\x20\x00\x20\x01\x6a\x23\x00\x46\x71"
        code += b"\x04\x40\x20\x00\x24\x00\x41\x00\x0f\x0b"
    # align = max(align, 1); mask = align - 1
    # ptr = (heap + (align - 1)) & ~(align - 1)
    code += b"\x23\x00"  # global.get 0 (heap)
    code += b"\x20\x02\x41\x01\x6B\x6A"  # local.get 2; i32.const 1; i32.sub; i32.add
    code += b"\x20\x02\x41\x01\x6B\x41" + sleb(-1) + b"\x73\x71"  # (align-1) ^ -1; i32.and
    code += b"\x22\x04"  # local.tee 4 (ptr)
    code += b"\x20\x03\x6A"  # local.get 3 (new_size); i32.add
    code += b"\x22\x05"  # local.tee 5 (end)
    code += b"\x24\x00"  # global.set 0 (heap = end)
    # if end > memory.size * 65536, grow memory
    code += b"\x20\x05"  # local.get 5 (end)
    code += b"\x3F\x00\x41" + sleb(16) + b"\x74"  # memory.size 0; i32.const 16; i32.shl
    code += b"\x4B"  # i32.gt_u
    code += b"\x04\x40"  # if (void)
    # needed_pages = ((end - (memory.size << 16)) + 65535) >> 16
    code += b"\x20\x05"  # local.get 5
    code += b"\x3F\x00\x41" + sleb(16) + b"\x74"  # memory.size << 16
    code += b"\x6B"  # i32.sub
    code += b"\x41" + sleb(65535) + b"\x6A"  # i32.const 65535; i32.add
    code += b"\x41" + sleb(16) + b"\x76"  # i32.const 16; i32.shr_u
    code += b"\x40\x00"  # memory.grow 0
    code += b"\x41" + sleb(-1) + b"\x46"  # i32.const -1; i32.eq
    code += b"\x04\x40\x00\x0B"  # if unreachable end
    code += b"\x0B"  # end if
    code += b"\x20\x04"  # local.get 4 (ptr)

    code_sec = section(10, vec([core_func_body([(2, VAL_I32)], bytes(code))]))
    return b"\x00asm\x01\x00\x00\x00" + type_sec + func_sec + mem_sec + global_sec + export_sec + code_sec


class StringTable:
    """Packs UTF-8 literals into linear memory starting at offset 1024."""

    def __init__(self, base: int = 1024) -> None:
        self.base = base
        self.buf = bytearray()

    def add(self, text: str) -> tuple[int, int]:
        raw = text.encode("utf-8")
        offset = self.base + len(self.buf)
        self.buf.extend(raw)
        return offset, len(raw)


def emit_i32_const(v: int) -> bytes:
    return b"\x41" + sleb(v)


def emit_f32_const(v: float) -> bytes:
    return b"\x43" + struct.pack("<f", v)


def build_logic_module(steps: list[tuple[str, ...]], ok_json: str | None) -> bytes:
    """Core module 1: imports memory + commands_run + control_progress and exports execute.

    `steps` is a list of:
      ("progress", fraction_f32, message_str)
      ("command", command_name_str, args_json_str)
    If `ok_json` is None, the result of the final command is returned directly from retptr (256).
    Otherwise, ok(`ok_json`) is written into retptr (256) after all steps succeed.
    """
    RETPTR = 256
    strings = StringTable(1024)

    # Core types:
    # 0: commands_run(cmd_ptr, cmd_len, args_ptr, args_len, retptr) -> ()
    # 1: control_progress(fraction: f32, msg_ptr, msg_len) -> ()
    # 2: execute(entry_ptr, entry_len, params_ptr, params_len) -> retptr
    type_sec = section(
        1,
        vec(
            [
                core_func_type([VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32], []),
                core_func_type([VAL_F32, VAL_I32, VAL_I32], []),
                core_func_type([VAL_I32, VAL_I32, VAL_I32, VAL_I32], [VAL_I32]),
            ]
        ),
    )

    # Imports:
    # memory 0: env.memory (min 1)
    # func 0: env.commands_run (type 0)
    # func 1: env.control_progress (type 1)
    import_sec = section(
        2,
        vec(
            [
                core_name("env") + core_name("memory") + b"\x02\x00" + uleb(1),
                core_name("env") + core_name("commands_run") + b"\x00" + uleb(0),
                core_name("env") + core_name("control_progress") + b"\x00" + uleb(1),
            ]
        ),
    )

    # Defined func 2: execute (type 2)
    func_sec = section(3, vec([uleb(2)]))
    export_sec = section(7, vec([core_name("execute") + b"\x00" + uleb(2)]))

    body = bytearray()
    needs_rev_locals = any(step[0] == "command_with_prev_revision" for step in steps)
    scratch_buf = 512
    for idx, step in enumerate(steps):
        kind = step[0]
        if kind == "progress":
            _, frac, msg = step
            m_ptr, m_len = strings.add(msg)
            body += emit_f32_const(float(frac))
            body += emit_i32_const(m_ptr)
            body += emit_i32_const(m_len)
            body += b"\x10" + uleb(1)  # call control_progress
        elif kind == "command":
            _, cmd_name, cmd_args = step
            c_ptr, c_len = strings.add(cmd_name)
            a_ptr, a_len = strings.add(cmd_args)
            body += emit_i32_const(c_ptr)
            body += emit_i32_const(c_len)
            body += emit_i32_const(a_ptr)
            body += emit_i32_const(a_len)
            body += emit_i32_const(RETPTR)
            body += b"\x10" + uleb(0)  # call commands_run
            # Unless this is the final step with ok_json is None, propagate err immediately.
            is_last = idx == len(steps) - 1
            if not (is_last and ok_json is None):
                body += emit_i32_const(RETPTR)
                body += b"\x2D\x00\x00"  # i32.load8_u align=0 offset=0
                body += b"\x04\x40"  # if (discriminant != 0 => err)
                body += emit_i32_const(RETPTR)
                body += b"\x0F"  # return retptr
                body += b"\x0B"  # end if
        elif kind == "command_with_prev_revision":
            # Parse `"revision":<digits>` from the previous command's Ok(json) reply in RETPTR,
            # assemble `<prefix><digits>}` in scratch memory, and invoke `cmd_name`.
            _, cmd_name, args_prefix = step
            c_ptr, c_len = strings.add(cmd_name)
            p_ptr, p_len = strings.add(args_prefix)
            n_ptr, n_len = strings.add('"revision":')
            # local 4 = src_cur, local 5 = src_end, local 6 = dst_cur,
            # local 7 = byte, local 8 = needle_i, local 9 = copy_i,
            # local 10 = brace_depth, local 11 = in_string
            body += emit_i32_const(RETPTR) + b"\x28\x02\x04\x21\x04"  # src_cur = load(RETPTR+4)
            body += b"\x20\x04" + emit_i32_const(RETPTR) + b"\x28\x02\x08\x6A\x21\x05"  # src_end = src_cur + load(RETPTR+8)
            # Copy args_prefix into scratch_buf[0..p_len]
            body += emit_i32_const(0) + b"\x21\x09"
            body += b"\x03\x40"  # loop
            body += emit_i32_const(scratch_buf) + b"\x20\x09\x6A"
            body += emit_i32_const(p_ptr) + b"\x20\x09\x6A\x2D\x00\x00"
            body += b"\x3A\x00\x00"
            body += b"\x20\x09" + emit_i32_const(1) + b"\x6A\x22\x09" + emit_i32_const(p_len) + b"\x49\x0D\x00\x0B"
            body += emit_i32_const(scratch_buf + p_len) + b"\x21\x06"  # dst_cur = scratch_buf + p_len
            # Locate top-level (brace_depth == 1, outside strings) `"revision":` in [src_cur, src_end)
            body += emit_i32_const(0) + b"\x21\x0A"  # depth = 0
            body += emit_i32_const(0) + b"\x21\x0B"  # in_str = 0
            body += b"\x02\x40\x03\x40"  # outer block { outer loop {
            body += b"\x20\x04\x20\x05\x4F\x0D\x01"  # if src_cur >= src_end: break outer
            # If in_str == 0 && depth == 1 && src_cur + n_len <= src_end, test needle
            body += b"\x20\x0B\x45"  # in_str == 0
            body += b"\x20\x0A" + emit_i32_const(1) + b"\x46\x71"  # && depth == 1
            body += b"\x20\x04" + emit_i32_const(n_len) + b"\x6A\x20\x05\x4D\x71"  # && src_cur + n_len <= src_end
            body += b"\x04\x40"  # if candidate {
            body += emit_i32_const(0) + b"\x21\x08"  # needle_i = 0
            body += b"\x02\x40\x03\x40"  # inner block { inner loop {
            body += b"\x20\x04\x20\x08\x6A\x2D\x00\x00"  # mem[src_cur + needle_i]
            body += emit_i32_const(n_ptr) + b"\x20\x08\x6A\x2D\x00\x00"  # mem[n_ptr + needle_i]
            body += b"\x47\x0D\x01"  # if ne: break inner block
            body += b"\x20\x08" + emit_i32_const(1) + b"\x6A\x22\x08" + emit_i32_const(n_len) + b"\x49\x0D\x00"
            # Matched! depth 0=inner loop, 1=inner block, 2=if, 3=outer loop, 4=outer block
            body += b"\x20\x04" + emit_i32_const(n_len) + b"\x6A\x21\x04\x0C\x04"  # src_cur += n_len; break outer block
            body += b"\x0B\x0B"  # end inner loop, end inner block
            body += b"\x0B"  # end if candidate
            # Advance JSON lexer state by byte = mem[src_cur]
            body += b"\x20\x04\x2D\x00\x00\x21\x07"  # byte = mem[src_cur]
            body += b"\x20\x0B\x04\x40"  # if in_str != 0 {
            body += b"\x20\x07" + emit_i32_const(92) + b"\x46\x04\x40"  # if byte == '\\' {
            body += b"\x20\x04" + emit_i32_const(2) + b"\x6A\x21\x04\x0C\x02"  # src_cur += 2; continue outer loop (depth 2)
            body += b"\x0B"  # end if '\\'
            body += b"\x20\x07" + emit_i32_const(34) + b"\x46\x04\x40"  # if byte == '"' {
            body += emit_i32_const(0) + b"\x21\x0B"  # in_str = 0
            body += b"\x0B"  # end if '"'
            body += b"\x05"  # } else { (in_str == 0)
            body += b"\x20\x07" + emit_i32_const(34) + b"\x46\x04\x40"  # if byte == '"' {
            body += emit_i32_const(1) + b"\x21\x0B"  # in_str = 1
            body += b"\x05"  # } else {
            body += b"\x20\x07" + emit_i32_const(123) + b"\x46\x04\x40"  # if byte == '{' {
            body += b"\x20\x0A" + emit_i32_const(1) + b"\x6A\x21\x0A"  # depth += 1
            body += b"\x05"  # } else {
            body += b"\x20\x07" + emit_i32_const(125) + b"\x46\x04\x40"  # if byte == '}' {
            body += b"\x20\x0A" + emit_i32_const(1) + b"\x6B\x21\x0A"  # depth -= 1
            body += b"\x0B\x0B\x0B"  # end if '}', end if '{', end if '"'
            body += b"\x0B"  # end if in_str
            body += b"\x20\x04" + emit_i32_const(1) + b"\x6A\x21\x04\x0C\x00"  # src_cur += 1; continue outer loop
            body += b"\x0B\x0B"  # end outer loop, end outer block
            # Copy ASCII digits '0'..'9' from src_cur into dst_cur
            body += b"\x02\x40\x03\x40"  # block { loop {
            body += b"\x20\x04\x20\x05\x4F\x0D\x01"  # if src_cur >= src_end: break
            body += b"\x20\x04\x2D\x00\x00\x22\x07"  # byte = mem[src_cur]
            body += emit_i32_const(48) + b"\x49\x0D\x01"  # if byte < '0': break
            body += b"\x20\x07" + emit_i32_const(57) + b"\x4B\x0D\x01"  # if byte > '9': break
            body += b"\x20\x06\x20\x07\x3A\x00\x00"  # mem[dst_cur] = byte
            body += b"\x20\x06" + emit_i32_const(1) + b"\x6A\x21\x06"  # dst_cur += 1
            body += b"\x20\x04" + emit_i32_const(1) + b"\x6A\x21\x04\x0C\x00"  # src_cur += 1; continue
            body += b"\x0B\x0B"  # end loop, end block
            # Append closing '}'
            body += b"\x20\x06" + emit_i32_const(125) + b"\x3A\x00\x00"
            body += b"\x20\x06" + emit_i32_const(1) + b"\x6A\x21\x06"
            # Call commands_run(cmd, scratch_buf[..dst_cur - scratch_buf], RETPTR)
            body += emit_i32_const(c_ptr)
            body += emit_i32_const(c_len)
            body += emit_i32_const(scratch_buf)
            body += b"\x20\x06" + emit_i32_const(scratch_buf) + b"\x6B"
            body += emit_i32_const(RETPTR)
            body += b"\x10" + uleb(0)
            is_last = idx == len(steps) - 1
            if not (is_last and ok_json is None):
                body += emit_i32_const(RETPTR)
                body += b"\x2D\x00\x00"
                body += b"\x04\x40"
                body += emit_i32_const(RETPTR)
                body += b"\x0F\x0B"
        else:
            raise ValueError(f"unknown step kind: {kind}")

    if ok_json is not None:
        o_ptr, o_len = strings.add(ok_json)
        # retptr[0] = 0 (Ok discriminant)
        body += emit_i32_const(RETPTR) + emit_i32_const(0) + b"\x3A\x00\x00"  # i32.store8
        # retptr[4..8] = o_ptr
        body += emit_i32_const(RETPTR) + emit_i32_const(o_ptr) + b"\x36\x02\x04"  # i32.store offset=4
        # retptr[8..12] = o_len
        body += emit_i32_const(RETPTR) + emit_i32_const(o_len) + b"\x36\x02\x08"  # i32.store offset=8

    body += emit_i32_const(RETPTR)

    func_locals = [(8, VAL_I32)] if needs_rev_locals else []
    code_sec = section(10, vec([core_func_body(func_locals, bytes(body))]))
    # Data segment: active, memory 0, offset strings.base
    data_seg = b"\x00" + emit_i32_const(strings.base) + b"\x0B" + uleb(len(strings.buf)) + bytes(strings.buf)
    data_sec = section(11, vec([data_seg]))

    return b"\x00asm\x01\x00\x00\x00" + type_sec + import_sec + func_sec + export_sec + code_sec + data_sec


# ---------------------------------------------------------------------------
# Component Model binary wrapper for craft:plugin@0.2.0 command-plugin world
# ---------------------------------------------------------------------------

PRIM_BOOL = 0x7F
PRIM_F32 = 0x76
PRIM_STRING = 0x73


def comp_type_record(fields: list[tuple[str, bytes]]) -> bytes:
    return b"\x72" + vec([core_name(name) + ty for name, ty in fields])


def comp_type_variant(cases: list[tuple[str, bytes | None]]) -> bytes:
    encoded = []
    for name, payload in cases:
        if payload is None:
            encoded.append(core_name(name) + b"\x00\x00")
        else:
            encoded.append(core_name(name) + b"\x01" + payload + b"\x00")
    return b"\x71" + vec(encoded)


def comp_type_result(ok_ty: bytes | None, err_ty: bytes | None) -> bytes:
    ok_part = b"\x00" if ok_ty is None else b"\x01" + ok_ty
    err_part = b"\x00" if err_ty is None else b"\x01" + err_ty
    return b"\x6A" + ok_part + err_part


def comp_type_func(params: list[tuple[str, bytes]], result: bytes | None) -> bytes:
    param_bytes = vec([core_name(name) + ty for name, ty in params])
    res_bytes = b"\x01\x00" if result is None else b"\x00" + result
    return b"\x40" + param_bytes + res_bytes


def inst_decl_type(ty: bytes) -> bytes:
    return b"\x01" + ty


def inst_decl_alias_outer_type(depth: int, idx: int) -> bytes:
    # instancedecl 0x02 (alias) + sort 0x03 (type) + kind 0x02 (outer) + depth + idx
    return b"\x02\x03\x02" + uleb(depth) + uleb(idx)


def inst_decl_export_type_eq(name: str, local_ty_idx: int) -> bytes:
    # instancedecl 0x04 (export) + nameattributes + externtype (0x03 type, 0x00 eq, idx)
    return b"\x04" + kebab_name(name) + b"\x03\x00" + uleb(local_ty_idx)


def inst_decl_export_func(name: str, local_ty_idx: int) -> bytes:
    return b"\x04" + kebab_name(name) + b"\x01" + uleb(local_ty_idx)


def build_component(logic_module: bytes, heap_start: int = 4096, reuse_reply: bool = False) -> bytes:
    """Wrap `logic_module` into a valid `craft:plugin@0.2.0` command-plugin component."""
    mem_module = build_memory_module(heap_start, reuse_reply)
    parts = [b"\x00asm\x0D\x00\x01\x00"]

    # 1. Core module 0 (memory + cabi_realloc) & Core module 1 (logic)
    parts.append(section(1, mem_module))
    parts.append(section(1, logic_module))

    # 2. Instantiate core module 0 -> core instance 0
    parts.append(section(2, vec([b"\x00" + uleb(0) + vec([])])))

    # 3. Alias memory (core mem 0) and cabi_realloc (core func 0) from core instance 0
    parts.append(
        section(
            6,
            vec(
                [
                    b"\x00\x02\x01" + uleb(0) + core_name("memory"),
                    b"\x00\x00\x01" + uleb(0) + core_name("cabi_realloc"),
                ]
            ),
        )
    )

    # 4. Component type 0: instance type for craft:plugin/types@0.2.0
    types_inst_type = b"\x42" + vec(
        [
            inst_decl_type(bytes([PRIM_STRING])),  # local 0: string
            inst_decl_export_type_eq("json", 0),  # local 1: json
            inst_decl_type(
                comp_type_record([("command", bytes([PRIM_STRING])), ("reason", bytes([PRIM_STRING]))])
            ),  # local 2: command-failure
            inst_decl_export_type_eq("command-failure", 2),  # local 3
            inst_decl_type(
                comp_type_record([("field", bytes([PRIM_STRING])), ("reason", bytes([PRIM_STRING]))])
            ),  # local 4: field-failure
            inst_decl_export_type_eq("field-failure", 4),  # local 5
            inst_decl_type(
                comp_type_variant(
                    [
                        ("permission-denied", bytes([PRIM_STRING])),
                        ("command-failed", uleb(3)),
                        ("limit-exceeded", bytes([PRIM_STRING])),
                        ("invalid-manifest", uleb(5)),
                        ("invalid-input", uleb(5)),
                        ("trap", bytes([PRIM_STRING])),
                        ("cancelled", None),
                        ("unsupported", bytes([PRIM_STRING])),
                    ]
                )
            ),  # local 6: plugin-error
            inst_decl_export_type_eq("plugin-error", 6),  # local 7
        ]
    )
    parts.append(section(7, vec([types_inst_type])))

    # 5. Import instance 0: craft:plugin/types@0.2.0 (externtype 0x05 instance, type 0)
    parts.append(section(10, vec([iface_name("craft:plugin/types@0.2.0") + b"\x05" + uleb(0)])))

    # 6. Alias json (type 1) and plugin-error (type 2) from instance 0
    parts.append(
        section(
            6,
            vec(
                [
                    b"\x03\x00" + uleb(0) + core_name("json"),
                    b"\x03\x00" + uleb(0) + core_name("plugin-error"),
                ]
            ),
        )
    )

    # 7. Type 3: craft:plugin/commands@0.2.0, Type 4: craft:plugin/control@0.2.0
    commands_inst_type = b"\x42" + vec(
        [
            inst_decl_alias_outer_type(1, 1),  # local 0: json
            inst_decl_export_type_eq("json", 0),  # local 1
            inst_decl_alias_outer_type(1, 2),  # local 2: plugin-error
            inst_decl_export_type_eq("plugin-error", 2),  # local 3
            inst_decl_type(comp_type_result(uleb(1), uleb(3))),  # local 4: result<json, plugin-error>
            inst_decl_type(
                comp_type_func([("command", bytes([PRIM_STRING])), ("args", uleb(1))], uleb(4))
            ),  # local 5: run func
            inst_decl_export_func("run", 5),
        ]
    )
    control_inst_type = b"\x42" + vec(
        [
            inst_decl_type(
                comp_type_func([("fraction", bytes([PRIM_F32])), ("message", bytes([PRIM_STRING]))], None)
            ),  # local 0: progress
            inst_decl_export_func("progress", 0),
        ]
    )
    parts.append(section(7, vec([commands_inst_type, control_inst_type])))

    # 8. Import instance 1 (commands) and instance 2 (control)
    parts.append(
        section(
            10,
            vec(
                [
                    iface_name("craft:plugin/commands@0.2.0") + b"\x05" + uleb(3),
                    iface_name("craft:plugin/control@0.2.0") + b"\x05" + uleb(4),
                ]
            ),
        )
    )

    # 9. Alias component func 0 = commands.run, component func 1 = control.progress
    parts.append(
        section(
            6,
            vec(
                [
                    b"\x01\x00" + uleb(1) + core_name("run"),
                    b"\x01\x00" + uleb(2) + core_name("progress"),
                ]
            ),
        )
    )

    # 10. Lower component funcs -> core func 1 (commands_run), core func 2 (control_progress)
    lower_run = b"\x01\x00" + uleb(0) + vec([b"\x03" + uleb(0), b"\x04" + uleb(0)])
    lower_progress = b"\x01\x00" + uleb(1) + vec([b"\x03" + uleb(0)])
    parts.append(section(8, vec([lower_run, lower_progress])))

    # 11. Synthetic core instance 1 ("env") + instantiate core module 1 -> core instance 2
    env_inst = b"\x01" + vec(
        [
            core_name("memory") + b"\x02" + uleb(0),
            core_name("commands_run") + b"\x00" + uleb(1),
            core_name("control_progress") + b"\x00" + uleb(2),
            *([core_name("cabi_realloc") + b"\x00" + uleb(0)] if reuse_reply else []),
        ]
    )
    logic_inst = b"\x00" + uleb(1) + vec([core_name("env") + b"\x12" + uleb(1)])
    parts.append(section(2, vec([env_inst, logic_inst])))

    # 12. Alias core func 3 = execute from core instance 2
    parts.append(section(6, vec([b"\x00\x00\x01" + uleb(2) + core_name("execute")])))

    # 13. Component type 5 = result<json, plugin-error>, type 6 = execute func type
    res_ty = comp_type_result(uleb(1), uleb(2))
    exec_fn_ty = comp_type_func([("entry", bytes([PRIM_STRING])), ("params", uleb(1))], uleb(5))
    parts.append(section(7, vec([res_ty, exec_fn_ty])))

    # 14. Lift core func 3 -> component func 2 (execute)
    lift_exec = b"\x00\x00" + uleb(3) + vec([b"\x03" + uleb(0), b"\x04" + uleb(0)]) + uleb(6)
    parts.append(section(8, vec([lift_exec])))

    # 15. Component instance 3 exporting json, plugin-error, execute
    entry_inst = b"\x01" + vec(
        [
            kebab_name("json") + b"\x03" + uleb(1),
            kebab_name("plugin-error") + b"\x03" + uleb(2),
            kebab_name("execute") + b"\x01" + uleb(2),
        ]
    )
    parts.append(section(5, vec([entry_inst])))

    # 16. Component export craft:plugin/entry@0.2.0 (instance 3, no trailing externtype)
    parts.append(section(11, vec([iface_name("craft:plugin/entry@0.2.0") + b"\x05" + uleb(3) + b"\x00"])))

    return b"".join(parts)


# ---------------------------------------------------------------------------
# Original PCBCraft proof fixtures
# ---------------------------------------------------------------------------

READ_SHEET_MANIFEST = {
    "id": "read-sheet",
    "name": "Sheet Summary Reader",
    "version": "0.1.0",
    "description": "Reads the active schematic sheet through schematic.inspect_sheet without modifying the project.",
    "capabilities": ["commands@0.2"],
    "runtime": {
        "module": "plugin.wasm",
        "entries": [
            {
                "name": "inspect-sheet",
                "effect": "read",
                "input_schema": {
                    "type": "object",
                    "properties": {},
                    "additionalProperties": False,
                },
            }
        ],
        "commands": ["schematic.inspect_sheet"],
        "limits": {
            "fuel": 1_000_000,
            "memory_mib": 1,
            "deadline_ms": 5_000,
            "host_calls": 16,
        },
    },
}

READ_SHEET_WAT = """\
;; Original PCBCraft read fixture component (built by scripts/build-plugin-fixtures.py).
;; World: craft:plugin@0.2.0 command-plugin
;; Entry: inspect-sheet (effect: read)
;; Steps:
;;   1. control.progress(0.5, "Reading sheet")
;;   2. commands.run("schematic.inspect_sheet", "{}") -> returned directly
(component
  (import "craft:plugin/types@0.2.0" (instance $types
    (export "json" (type (eq string)))
    (export "command-failure" (type (record (field "command" string) (field "reason" string))))
    (export "field-failure" (type (record (field "field" string) (field "reason" string))))
    (export "plugin-error" (type (variant
      (case "permission-denied" string)
      (case "command-failed" (type "command-failure"))
      (case "limit-exceeded" string)
      (case "invalid-manifest" (type "field-failure"))
      (case "invalid-input" (type "field-failure"))
      (case "trap" string)
      (case "cancelled")
      (case "unsupported" string))))))
  (import "craft:plugin/commands@0.2.0" (instance $commands
    (export "run" (func (param "command" string) (param "args" string)
                        (result (result string (error (type "plugin-error"))))))))
  (import "craft:plugin/control@0.2.0" (instance $control
    (export "progress" (func (param "fraction" f32) (param "message" string)))))
  (export "craft:plugin/entry@0.2.0" (instance
    (export "execute" (func (param "entry" string) (param "params" string)
                            (result (result string (error (type "plugin-error")))))))))
"""

TWO_EDITS_MANIFEST = {
    "id": "two-edits",
    "name": "Rename and Place",
    "version": "0.1.0",
    "description": "Renames the open project and places one resistor symbol inside one transaction.",
    "capabilities": ["commands@0.2"],
    "runtime": {
        "module": "plugin.wasm",
        "entries": [
            {
                "name": "rename-and-place",
                "effect": "edit",
                "input_schema": {
                    "type": "object",
                    "properties": {},
                    "additionalProperties": False,
                },
            }
        ],
        "commands": ["project.rename", "schematic.place_symbol"],
        "limits": {
            "fuel": 2_000_000,
            "memory_mib": 1,
            "deadline_ms": 5_000,
            "host_calls": 16,
        },
    },
}

TWO_EDITS_WAT = """\
;; Original PCBCraft two-edit fixture component (built by scripts/build-plugin-fixtures.py).
;; World: craft:plugin@0.2.0 command-plugin
;; Entry: rename-and-place (effect: edit)
;; Steps:
;;   1. control.progress(0.25, "Renaming project")
;;   2. commands.run("project.rename", "{\\"name\\":\\"Plugin Renamed\\"}") -> reads scratch `revision`
;;   3. control.progress(0.75, "Placing symbol")
;;   4. commands.run("schematic.place_symbol", "{\\"definition\\":\\"resistor\\",\\"x_nm\\":0,\\"y_nm\\":0,\\"expected_revision\\":<rev>}")
;;   5. return ok("{\\"renamed\\":\\"Plugin Renamed\\",\\"placed\\":\\"resistor\\"}")
(component
  (import "craft:plugin/types@0.2.0" (instance $types
    (export "json" (type (eq string)))
    (export "command-failure" (type (record (field "command" string) (field "reason" string))))
    (export "field-failure" (type (record (field "field" string) (field "reason" string))))
    (export "plugin-error" (type (variant
      (case "permission-denied" string)
      (case "command-failed" (type "command-failure"))
      (case "limit-exceeded" string)
      (case "invalid-manifest" (type "field-failure"))
      (case "invalid-input" (type "field-failure"))
      (case "trap" string)
      (case "cancelled")
      (case "unsupported" string))))))
  (import "craft:plugin/commands@0.2.0" (instance $commands
    (export "run" (func (param "command" string) (param "args" string)
                        (result (result string (error (type "plugin-error"))))))))
  (import "craft:plugin/control@0.2.0" (instance $control
    (export "progress" (func (param "fraction" f32) (param "message" string)))))
  (export "craft:plugin/entry@0.2.0" (instance
    (export "execute" (func (param "entry" string) (param "params" string)
                            (result (result string (error (type "plugin-error")))))))))
"""


def fixtures() -> dict[str, dict[str, bytes]]:
    read_wasm = build_component(
        build_logic_module(
            [
                ("progress", 0.5, "Reading sheet"),
                ("command", "schematic.inspect_sheet", "{}"),
            ],
            ok_json=None,
        )
    )
    two_edits_wasm = build_component(
        build_logic_module(
            [
                ("progress", 0.25, "Renaming project"),
                ("command", "project.rename", '{"name":"Plugin Renamed"}'),
                ("progress", 0.75, "Placing symbol"),
                (
                    "command_with_prev_revision",
                    "schematic.place_symbol",
                    '{"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":',
                ),
            ],
            ok_json='{"renamed":"Plugin Renamed","placed":"resistor"}',
        )
    )
    return {
        "read-sheet": {
            "manifest.json": (json.dumps(READ_SHEET_MANIFEST, indent=2) + "\n").encode("utf-8"),
            "plugin.wat": READ_SHEET_WAT.encode("utf-8"),
            "plugin.wasm": read_wasm,
        },
        "two-edits": {
            "manifest.json": (json.dumps(TWO_EDITS_MANIFEST, indent=2) + "\n").encode("utf-8"),
            "plugin.wat": TWO_EDITS_WAT.encode("utf-8"),
            "plugin.wasm": two_edits_wasm,
        },
    }


def rust_proof(destination: Path, benchmark: bool = False) -> None:
    # Fail the link if the Rust stack/static data no longer fit the first page.
    with tempfile.TemporaryDirectory() as tmp:
        module = Path(tmp) / "proof.wasm"
        subprocess.run([
            "rustc", "--edition=2024", "--crate-type=cdylib", "--target=wasm32-unknown-unknown",
            "-Copt-level=s", "-Cpanic=abort", "-Cstrip=symbols", "-Clink-arg=--import-memory",
            "-Clink-arg=-zstack-size=16384", "-Clink-arg=--initial-memory=65536",
            str(FIXTURES_DIR / ("bench_workflow.rs" if benchmark else "proof.rs")), "-o", str(module),
        ], check=True)
        component = build_component(module.read_bytes(), heap_start=65536, reuse_reply=benchmark)
    for name in (("bench-workflow",) if benchmark else ("read-sheet", "two-edits")):
        package = destination / name
        package.mkdir(parents=True, exist_ok=True)
        (package / "manifest.json").write_bytes((FIXTURES_DIR / name / "manifest.json").read_bytes())
        (package / "plugin.wasm").write_bytes(component)
    print(f"Rust proof component: {hashlib.sha256(component).hexdigest()}")


def main(argv: list[str]) -> int:
    if argv[1:2] in (["--rust"], ["--bench"]):
        if len(argv) != 3:
            raise SystemExit("--rust/--bench requires an output directory")
        rust_proof(Path(argv[2]), benchmark=argv[1] == "--bench")
        return 0
    check = "--check" in argv[1:]
    all_fixtures = fixtures()
    mismatches: list[str] = []
    for folder, files in all_fixtures.items():
        pkg_dir = FIXTURES_DIR / folder
        if not check:
            pkg_dir.mkdir(parents=True, exist_ok=True)
        for name, expected in files.items():
            target = pkg_dir / name
            digest = hashlib.sha256(expected).hexdigest()
            if check:
                if not target.exists() or target.read_bytes() != expected:
                    mismatches.append(str(target.relative_to(ROOT)))
            else:
                target.write_bytes(expected)
            print(f"{folder}/{name}: {len(expected)} bytes  sha256={digest}")
    if mismatches:
        print("MISMATCH:", ", ".join(mismatches), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
