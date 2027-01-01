# Generated from docs/schemas/command-contracts.json (command_api_version 5)
# and crates/engine/src/plugin_host.rs (COMMANDS) by scripts/generate_python_command_bindings.py.
# Do not edit.

COMMANDS = ('annotate.apply', 'annotate.preview', 'pcb.set_property', 'project.rename', 'schematic.inspect_sheet', 'schematic.place_symbol')


def _expected_text(names):
    if not names:
        return "none"
    parts = []
    for py_name, contract_name in names:
        if py_name == contract_name:
            parts.append(contract_name)
        else:
            parts.append(contract_name + " (pass as " + py_name + "=)")
    return ", ".join(parts)


def _call(command, positional, given, names, required):
    if positional:
        raise TypeError(
            command + ": positional arguments are not accepted; expected keyword arguments: " + _expected_text(names)
        )
    by_python = {}
    for py_name, contract_name in names:
        by_python[py_name] = contract_name
    unknown = []
    args = {}
    for key in given:
        if key in by_python:
            args[by_python[key]] = given[key]
        else:
            unknown.append(key)
    if unknown:
        unknown.sort()
        raise TypeError(
            command + ": unknown argument(s): " + ", ".join(unknown) + "; expected: " + _expected_text(names)
        )
    missing = []
    for req in required:
        if req not in args:
            missing.append(req)
    if missing:
        raise TypeError(
            command + ": missing required argument(s): " + ", ".join(missing) + "; expected: " + _expected_text(names)
        )
    return run(command, args)


class _Namespace:
    __slots__ = ("_name",)

    def __init__(self, name):
        self._name = name

    def __repr__(self):
        return "<pcbcraft namespace " + self._name + ">"

_P_annotate_apply = (('token', 'token'),)
_R_annotate_apply = ('token',)
_P_annotate_preview = (('expected_revision', 'expected_revision'), ('options', 'options'), ('part_instances', 'part_instances'), ('sheet', 'sheet'))
_P_pcb_set_property = (('board', 'board'), ('dry_run', 'dry_run'), ('expected_revision', 'expected_revision'), ('ids', 'ids'), ('max_objects', 'max_objects'), ('property', 'property'), ('value', 'value'))
_R_pcb_set_property = ('expected_revision', 'ids', 'property', 'value')
_P_project_rename = (('name', 'name'),)
_R_project_rename = ('name',)
_P_schematic_inspect_sheet = (('bounds', 'bounds'), ('expected_revision', 'expected_revision'), ('kinds', 'kinds'), ('limit', 'limit'), ('max_bytes', 'max_bytes'), ('offset', 'offset'), ('sheet', 'sheet'))
_P_schematic_place_symbol = (('auto_heal', 'auto_heal'), ('connect_pins', 'connect_pins'), ('definition', 'definition'), ('definition_digest', 'definition_digest'), ('definition_revision', 'definition_revision'), ('expected_revision', 'expected_revision'), ('join_nets', 'join_nets'), ('library', 'library'), ('rotation', 'rotation'), ('sheet', 'sheet'), ('unit', 'unit'), ('value', 'value'), ('x_nm', 'x_nm'), ('y_nm', 'y_nm'))
_R_schematic_place_symbol = ('definition', 'expected_revision', 'x_nm', 'y_nm')


class _annotate(_Namespace):
    def apply(self, /, *positional, **kwargs):
        return _call('annotate.apply', positional, kwargs, _P_annotate_apply, _R_annotate_apply)

    def preview(self, /, *positional, **kwargs):
        return _call('annotate.preview', positional, kwargs, _P_annotate_preview, ())


class _pcb(_Namespace):
    def set_property(self, /, *positional, **kwargs):
        return _call('pcb.set_property', positional, kwargs, _P_pcb_set_property, _R_pcb_set_property)


class _project(_Namespace):
    def rename(self, /, *positional, **kwargs):
        return _call('project.rename', positional, kwargs, _P_project_rename, _R_project_rename)


class _schematic(_Namespace):
    def inspect_sheet(self, /, *positional, **kwargs):
        return _call('schematic.inspect_sheet', positional, kwargs, _P_schematic_inspect_sheet, ())

    def place_symbol(self, /, *positional, **kwargs):
        return _call('schematic.place_symbol', positional, kwargs, _P_schematic_place_symbol, _R_schematic_place_symbol)


annotate = _annotate('annotate')
pcb = _pcb('pcb')
project = _project('project')
schematic = _schematic('schematic')

__all__ = ('annotate', 'pcb', 'project', 'schematic')
