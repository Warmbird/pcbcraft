# Generated from docs/schemas/command-contracts.json (command_api_version 5)
# and crates/engine/src/plugin_host.rs (COMMANDS) by scripts/generate_python_command_bindings.py.
# Do not edit.

from typing import Any, Literal, NotRequired, TypedDict

COMMANDS: tuple[str, ...]

class AnnotatePreviewOptionsSheetsValue(TypedDict):
    start: NotRequired[int]
    suffix: NotRequired[str]

class AnnotatePreviewOptions(TypedDict):
    order: NotRequired[Literal['across_then_down', 'across_then_up', 'up_then_across', 'down_then_across']]
    origin: NotRequired[Literal['part_center', 'designator']]
    renumber_unlocked: NotRequired[bool]
    reset_duplicates: NotRequired[bool]
    sheets: NotRequired[dict[str, AnnotatePreviewOptionsSheetsValue]]

class SchematicInspectSheetBoundsMax(TypedDict):
    x_nm: int
    y_nm: int

class SchematicInspectSheetBoundsMin(TypedDict):
    x_nm: int
    y_nm: int

class SchematicInspectSheetBounds(TypedDict):
    max: SchematicInspectSheetBoundsMax
    min: SchematicInspectSheetBoundsMin

class _AnnotateNamespace:
    def apply(self, *, token: str) -> dict[str, Any]: ...
    def preview(self, *, expected_revision: int = ..., options: AnnotatePreviewOptions = ..., part_instances: list[str] = ..., sheet: str = ...) -> dict[str, Any]: ...

class _PcbNamespace:
    def set_property(self, *, expected_revision: int, ids: list[str], property: Literal['width_nm', 'diameter_nm', 'drill_nm', 'locked'], value: int | bool, board: str = ..., dry_run: bool = ..., max_objects: int = ...) -> dict[str, Any]: ...

class _ProjectNamespace:
    def rename(self, *, name: str) -> dict[str, Any]: ...

class _SchematicNamespace:
    def inspect_sheet(self, *, bounds: SchematicInspectSheetBounds = ..., expected_revision: int = ..., kinds: list[Literal['symbols', 'wires', 'junctions', 'net_labels', 'hierarchical_labels', 'sheet_symbols', 'buses', 'bus_entries', 'texts', 'graphics']] = ..., limit: int = ..., max_bytes: int = ..., offset: int = ..., sheet: str = ...) -> dict[str, Any]: ...
    def place_symbol(self, *, definition: str, expected_revision: int, x_nm: int, y_nm: int, auto_heal: bool = ..., connect_pins: bool = ..., definition_digest: str = ..., definition_revision: int = ..., join_nets: bool = ..., library: str = ..., rotation: Literal[0, 90, 180, 270] = ..., sheet: str = ..., unit: str = ..., value: str = ...) -> dict[str, Any]: ...

annotate: _AnnotateNamespace
pcb: _PcbNamespace
project: _ProjectNamespace
schematic: _SchematicNamespace

__all__: tuple[str, ...]
