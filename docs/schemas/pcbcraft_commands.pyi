# DO NOT EDIT: generated from docs/schemas/command-contracts.json
# Regenerate with: python3 scripts/generate_command_interface.py --write
#
# Canonical typed command interface for PCBcraft Starlark script mode
# (starlark 0.14.x with top-level statements enabled).
# Source contract: command_api_version=1 (208 commands, 95 window_commands).
#
# Calling conventions:
# - Each command is exposed under its exact dot-separated namespace
#   (for example `pcb.add_via(...)`, `schematic.draw_wire(...)`, `ui.drag(...)`).
# - All command parameters are keyword-only (`*`).
# - Optional parameters use `= ...` (or their schema scalar default) and may be omitted;
#   `| None` is emitted only when the JSON Schema explicitly accepts `null`.
# - Top-level parameter names that collide with Python/Starlark reserved keywords
#   are escaped with a trailing underscore (for example `class_` -> wire key `"class"`,
#   `from_` -> wire key `"from"`).

from __future__ import annotations

from typing import Any, Final, Literal, NotRequired, TypeAlias, TypedDict, overload

COMMAND_API_VERSION: Final[int] = 1
CommandResult: TypeAlias = dict[str, Any]

class AppLibraryEditAction(TypedDict):
    """Allows additional properties."""
    changes: NotRequired[list[dict[str, Any]]]
    clearance_nm: NotRequired[int]
    jumper_groups: NotRequired[list[AppLibraryEditActionJumperGroupsItem]]
    net_ties: NotRequired[list[AppLibraryEditActionNetTiesItem]]
    operation: Literal["array", "delete", "duplicate", "edit_pins", "generate_courtyard", "insert", "metadata", "paste", "redo", "replace", "replace_many", "set_footprint_assets", "set_footprint_fields", "set_footprint_outline", "set_footprint_pad_groups", "set_footprint_process", "set_footprint_rule_areas", "set_mechanical_slots", "set_origin", "set_user_artwork", "transform", "undo"]

class AppLibraryEditActionJumperGroupsItem(TypedDict):
    id: str
    pads: list[str]

class AppLibraryEditActionNetTiesItem(TypedDict):
    id: str
    pads: list[str]

class AppLibraryPinRemapPinsItem(TypedDict):
    number: str
    object: str
    unit: str

class AppLibraryViewCenter(TypedDict):
    x_nm: int
    y_nm: int

class AppPartNewSymbol(TypedDict):
    id: str
    library: str
    revision: int

class AppPartOrderablePart(TypedDict):
    id: str
    library: str
    revision: int

class AppPartReferenceFieldField(TypedDict):
    field: Literal["category", "part", "symbol"]

class AppPartReferenceFieldVariant2(TypedDict):
    field: Literal["footprint", "new_package"]
    package: str

class AppPartReferenceReference(TypedDict):
    id: str
    library: str
    revision: int

class AppSetPreferencesPlacementFilter(TypedDict):
    category: NotRequired[dict[str, Any] | None]
    enabled: NotRequired[bool]
    footprint: NotRequired[bool]
    manufacturer: NotRequired[bool]
    parameters: NotRequired[list[dict[str, Any]]]

class ElectricalIntentInspectTargetNet(TypedDict):
    address: ElectricalIntentInspectTargetNetAddress
    kind: Literal["net"]

class ElectricalIntentInspectTargetNetAddress(TypedDict):
    net: str
    project: str
    scope: ElectricalIntentInspectTargetNetAddressScope

class ElectricalIntentInspectTargetNetAddressScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

ElectricalIntentInspectTargetNetClass = TypedDict(
    "ElectricalIntentInspectTargetNetClass",
    {
        "class": str,
        "kind": Literal["net_class"],
        "project": str,
    },
)

class ElectricalIntentSetIntent(TypedDict):
    working_voltage: NotRequired[ElectricalIntentSetIntentWorkingVoltage | None]

class ElectricalIntentSetIntentWorkingVoltage(TypedDict):
    basis: Literal["dc", "peak_ac"]
    magnitude: ElectricalIntentSetIntentWorkingVoltageMagnitude
    reference: ElectricalIntentSetIntentWorkingVoltageReferenceEarth | ElectricalIntentSetIntentWorkingVoltageReferenceNet

class ElectricalIntentSetIntentWorkingVoltageMagnitude(TypedDict):
    unit: Literal["V"]
    value: str

class ElectricalIntentSetIntentWorkingVoltageReferenceEarth(TypedDict):
    kind: Literal["earth"]

class ElectricalIntentSetIntentWorkingVoltageReferenceNet(TypedDict):
    address: ElectricalIntentSetIntentWorkingVoltageReferenceNetAddress
    kind: Literal["net"]

class ElectricalIntentSetIntentWorkingVoltageReferenceNetAddress(TypedDict):
    net: str
    project: str
    scope: ElectricalIntentSetIntentWorkingVoltageReferenceNetAddressScope

class ElectricalIntentSetIntentWorkingVoltageReferenceNetAddressScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class ElectricalIntentSetTargetNet(TypedDict):
    address: ElectricalIntentSetTargetNetAddress
    kind: Literal["net"]

class ElectricalIntentSetTargetNetAddress(TypedDict):
    net: str
    project: str
    scope: ElectricalIntentSetTargetNetAddressScope

class ElectricalIntentSetTargetNetAddressScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

ElectricalIntentSetTargetNetClass = TypedDict(
    "ElectricalIntentSetTargetNetClass",
    {
        "class": str,
        "kind": Literal["net_class"],
        "project": str,
    },
)

LibraryCheckSeverity = TypedDict(
    "LibraryCheckSeverity",
    {
        "package.pad.not_in_footprint": NotRequired[Literal["error", "warning"]],
        "package.pad.repeated": NotRequired[Literal["error", "warning"]],
        "package.pad.unaccounted": NotRequired[Literal["error", "warning"]],
        "package.terminal.unmapped": NotRequired[Literal["error", "warning"]],
        "pad.number.repeated": NotRequired[Literal["error", "warning"]],
    },
)

class LibraryPreviewPinRemapPinsItem(TypedDict):
    number: str
    object: str
    unit: str

class LibraryPreviewPinTableMapping(TypedDict):
    electrical_type: NotRequired[int]
    name: NotRequired[int]
    number: NotRequired[int]
    side: NotRequired[int]
    unit: NotRequired[int]

class NetClassesCreateRules(TypedDict):
    clearance_nm: NotRequired[int]
    edge_clearance_nm: NotRequired[int]
    max_via_diameter_nm: NotRequired[int]
    max_via_drill_nm: NotRequired[int]
    min_annular_ring_nm: NotRequired[int]
    min_track_width_nm: NotRequired[int]
    min_via_diameter_nm: NotRequired[int]
    min_via_drill_nm: NotRequired[int]
    preferred_track_width_nm: NotRequired[int]
    preferred_via_diameter_nm: NotRequired[int]
    preferred_via_drill_nm: NotRequired[int]

class NetClassesUpdateRules(TypedDict):
    clearance_nm: NotRequired[int]
    edge_clearance_nm: NotRequired[int]
    max_via_diameter_nm: NotRequired[int]
    max_via_drill_nm: NotRequired[int]
    min_annular_ring_nm: NotRequired[int]
    min_track_width_nm: NotRequired[int]
    min_via_diameter_nm: NotRequired[int]
    min_via_drill_nm: NotRequired[int]
    preferred_track_width_nm: NotRequired[int]
    preferred_via_diameter_nm: NotRequired[int]
    preferred_via_drill_nm: NotRequired[int]

class NetsInspectAppearanceTargetDerived(TypedDict):
    anchor: NetsInspectAppearanceTargetDerivedAnchor
    kind: Literal["derived"]

class NetsInspectAppearanceTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: NetsInspectAppearanceTargetDerivedAnchorScope
    terminal: str

class NetsInspectAppearanceTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class NetsInspectAppearanceTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: NetsInspectAppearanceTargetPersistentScope

class NetsInspectAppearanceTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class NetsInspectClassesTargetDerived(TypedDict):
    anchor: NetsInspectClassesTargetDerivedAnchor
    kind: Literal["derived"]

class NetsInspectClassesTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: NetsInspectClassesTargetDerivedAnchorScope
    terminal: str

class NetsInspectClassesTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class NetsInspectClassesTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: NetsInspectClassesTargetPersistentScope

class NetsInspectClassesTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class NetsPromoteAnchorLabel(TypedDict):
    label: str

class NetsPromoteAnchorNetLabel(TypedDict):
    net_label: str

class NetsPromoteAnchorSheetPin(TypedDict):
    sheet_pin: str

class NetsPromoteAnchorVariant1(TypedDict):
    symbol: str
    terminal: str

class NetsPromoteAnchorVariant5(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: NetsPromoteAnchorVariant5Scope
    terminal: str

class NetsPromoteAnchorVariant5Scope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class NetsResolveAmbiguityAnchorLabel(TypedDict):
    label: str

class NetsResolveAmbiguityAnchorNetLabel(TypedDict):
    net_label: str

class NetsResolveAmbiguityAnchorSheetPin(TypedDict):
    sheet_pin: str

class NetsResolveAmbiguityAnchorVariant1(TypedDict):
    symbol: str
    terminal: str

class NetsResolveAmbiguityAnchorVariant5(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: NetsResolveAmbiguityAnchorVariant5Scope
    terminal: str

class NetsResolveAmbiguityAnchorVariant5Scope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class NetsSetAppearanceAppearance(TypedDict):
    clear: NotRequired[list[Literal["color", "width_cp"]]]
    color: NotRequired[list[int]]
    width_cp: NotRequired[int]

class NetsSetAppearanceTargetDerived(TypedDict):
    anchor: NetsSetAppearanceTargetDerivedAnchor
    kind: Literal["derived"]

class NetsSetAppearanceTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: NetsSetAppearanceTargetDerivedAnchorScope
    terminal: str

class NetsSetAppearanceTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class NetsSetAppearanceTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: NetsSetAppearanceTargetPersistentScope

class NetsSetAppearanceTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class NetsSetClassesTargetDerived(TypedDict):
    anchor: NetsSetClassesTargetDerivedAnchor
    kind: Literal["derived"]

class NetsSetClassesTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: NetsSetClassesTargetDerivedAnchorScope
    terminal: str

class NetsSetClassesTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class NetsSetClassesTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: NetsSetClassesTargetPersistentScope

class NetsSetClassesTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class NetsSetPropertiesChanges(TypedDict):
    add_classes: NotRequired[list[str]]
    appearance: NotRequired[NetsSetPropertiesChangesAppearance | None]
    remove_classes: NotRequired[list[str]]

class NetsSetPropertiesChangesAppearance(TypedDict):
    clear: NotRequired[list[Literal["color", "width_cp"]]]
    color: NotRequired[list[int]]
    width_cp: NotRequired[int]

class NetsSetPropertiesTargetsItemDerived(TypedDict):
    anchor: NetsSetPropertiesTargetsItemDerivedAnchor
    kind: Literal["derived"]

class NetsSetPropertiesTargetsItemDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: NetsSetPropertiesTargetsItemDerivedAnchorScope
    terminal: str

class NetsSetPropertiesTargetsItemDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class NetsSetPropertiesTargetsItemPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: NetsSetPropertiesTargetsItemPersistentScope

class NetsSetPropertiesTargetsItemPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PartInstancesSetPinFunctionTarget(TypedDict):
    part: str
    terminal: str

class PartSetFieldsEditsItem(TypedDict):
    component: str
    fields: NotRequired[dict[str, PartSetFieldsEditsItemFieldsValue | None]]
    footprint: NotRequired[PartSetFieldsEditsItemFootprint]
    reference: NotRequired[str]
    value: NotRequired[str]

class PartSetFieldsEditsItemFieldsValue(TypedDict):
    name: str
    value: str

class PartSetFieldsEditsItemFootprint(TypedDict):
    definition: str
    definition_revision: int
    library: str
    mapping: dict[str, list[str] | str]
    unconnected_pads: NotRequired[list[str]]

class PartSetSelectionManufacturer(TypedDict):
    id: str
    library: str
    revision: int

class PartSetSelectionRequirementsValueOneOf(TypedDict):
    operator: Literal["one_of"]
    values: list[PartSetSelectionRequirementsValueOneOfValuesItem]

class PartSetSelectionRequirementsValueOneOfValuesItem(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class PartSetSelectionRequirementsValueRange(TypedDict):
    maximum: PartSetSelectionRequirementsValueRangeMaximum
    minimum: PartSetSelectionRequirementsValueRangeMinimum
    operator: Literal["range"]

class PartSetSelectionRequirementsValueRangeMaximum(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class PartSetSelectionRequirementsValueRangeMinimum(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class PartSetSelectionRequirementsValueVariant1(TypedDict):
    operator: Literal["at_least", "at_most", "exact"]
    value: PartSetSelectionRequirementsValueVariant1Value

class PartSetSelectionRequirementsValueVariant1Value(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class PcbAddDrawingPointsItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbAddDrawingText(TypedDict):
    content: str
    height_nm: int
    horizontal: Literal["end", "middle", "start"]
    mirrored: bool
    rotation_mdeg: int
    vertical: Literal["bottom", "middle", "top"]
    width_nm: int

class PcbAddRelationRelation(TypedDict):
    kind: Literal["align_h", "align_v", "aligned", "gap", "horizontal", "point_edge", "vertical"]
    label: NotRequired[PcbAddRelationRelationLabel | None]
    refs: list[PcbAddRelationRelationRefsItemBoardOrigin | PcbAddRelationRelationRefsItemCourtyardEdge | PcbAddRelationRelationRefsItemFpOrigin | PcbAddRelationRelationRefsItemPadCenter | PcbAddRelationRelationRefsItemPadCorner | PcbAddRelationRelationRefsItemPadEdge]
    suppressed: NotRequired[bool]

class PcbAddRelationRelationLabel(TypedDict):
    x_nm: int
    y_nm: int

class PcbAddRelationRelationRefsItemBoardOrigin(TypedDict):
    tag: Literal["board.origin"]

PcbAddRelationRelationRefsItemCourtyardEdge = TypedDict(
    "PcbAddRelationRelationRefsItemCourtyardEdge",
    {
        "def": PcbAddRelationRelationRefsItemCourtyardEdgeDefGenericThroughHole2 | PcbAddRelationRelationRefsItemCourtyardEdgeDefVariant1,
        "fp": int,
        "rect": int,
        "side": Literal["bottom", "left", "right", "top"],
        "tag": Literal["courtyard.edge"],
    },
)

class PcbAddRelationRelationRefsItemCourtyardEdgeDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbAddRelationRelationRefsItemCourtyardEdgeDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbAddRelationRelationRefsItemFpOrigin = TypedDict(
    "PcbAddRelationRelationRefsItemFpOrigin",
    {
        "def": PcbAddRelationRelationRefsItemFpOriginDefGenericThroughHole2 | PcbAddRelationRelationRefsItemFpOriginDefVariant1,
        "fp": int,
        "tag": Literal["fp.origin"],
    },
)

class PcbAddRelationRelationRefsItemFpOriginDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbAddRelationRelationRefsItemFpOriginDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbAddRelationRelationRefsItemPadCenter = TypedDict(
    "PcbAddRelationRelationRefsItemPadCenter",
    {
        "def": PcbAddRelationRelationRefsItemPadCenterDefGenericThroughHole2 | PcbAddRelationRelationRefsItemPadCenterDefVariant1,
        "fp": int,
        "pad": str,
        "tag": Literal["pad.center"],
    },
)

class PcbAddRelationRelationRefsItemPadCenterDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbAddRelationRelationRefsItemPadCenterDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbAddRelationRelationRefsItemPadCorner = TypedDict(
    "PcbAddRelationRelationRefsItemPadCorner",
    {
        "corner": Literal["ll", "lr", "ul", "ur"],
        "def": PcbAddRelationRelationRefsItemPadCornerDefGenericThroughHole2 | PcbAddRelationRelationRefsItemPadCornerDefVariant1,
        "fp": int,
        "pad": str,
        "tag": Literal["pad.corner"],
    },
)

class PcbAddRelationRelationRefsItemPadCornerDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbAddRelationRelationRefsItemPadCornerDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbAddRelationRelationRefsItemPadEdge = TypedDict(
    "PcbAddRelationRelationRefsItemPadEdge",
    {
        "def": PcbAddRelationRelationRefsItemPadEdgeDefGenericThroughHole2 | PcbAddRelationRelationRefsItemPadEdgeDefVariant1,
        "fp": int,
        "pad": str,
        "side": Literal["bottom", "left", "right", "top"],
        "tag": Literal["pad.edge"],
    },
)

class PcbAddRelationRelationRefsItemPadEdgeDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbAddRelationRelationRefsItemPadEdgeDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

class PcbAddTracksLayerChangesItem(TypedDict):
    at: int
    layer: str

class PcbAddTracksPointsItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbAddTracksReplacementsItem(TypedDict):
    points: list[PcbAddTracksReplacementsItemPointsItem]
    track: str

class PcbAddTracksReplacementsItemPointsItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbAddTracksViaMovesItem(TypedDict):
    at: PcbAddTracksViaMovesItemAt
    via: str

class PcbAddTracksViaMovesItemAt(TypedDict):
    x_nm: int
    y_nm: int

class PcbAddViaAt(TypedDict):
    x_nm: int
    y_nm: int

class PcbAddViaTargetDerived(TypedDict):
    anchor: PcbAddViaTargetDerivedAnchor
    kind: Literal["derived"]

class PcbAddViaTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: PcbAddViaTargetDerivedAnchorScope
    terminal: str

class PcbAddViaTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbAddViaTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: PcbAddViaTargetPersistentScope

class PcbAddViaTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbAddZoneHolesItemItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbAddZoneOptions(TypedDict):
    clearance_nm: NotRequired[int]
    connection: Literal["none", "solid", "thermal"]
    min_island_area_nm2: int
    priority: int
    remove_unconnected_islands: NotRequired[bool]
    spoke_width_nm: int
    thermal_gap_nm: int

class PcbAddZonePointsItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbAddZoneTargetDerived(TypedDict):
    anchor: PcbAddZoneTargetDerivedAnchor
    kind: Literal["derived"]

class PcbAddZoneTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: PcbAddZoneTargetDerivedAnchorScope
    terminal: str

class PcbAddZoneTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbAddZoneTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: PcbAddZoneTargetPersistentScope

class PcbAddZoneTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbAnalyzeTrackCapacityCurrent(TypedDict):
    unit: Literal["A"]
    value: str

class PcbAnalyzeTrackCapacityTargetDerived(TypedDict):
    anchor: PcbAnalyzeTrackCapacityTargetDerivedAnchor
    kind: Literal["derived"]

class PcbAnalyzeTrackCapacityTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: PcbAnalyzeTrackCapacityTargetDerivedAnchorScope
    terminal: str

class PcbAnalyzeTrackCapacityTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbAnalyzeTrackCapacityTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: PcbAnalyzeTrackCapacityTargetPersistentScope

class PcbAnalyzeTrackCapacityTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbAnalyzeTrackCapacityTemperatureRise(TypedDict):
    unit: Literal["K"]
    value: str

class PcbAnalyzeVoltageDropLoadsItem(TypedDict):
    current: PcbAnalyzeVoltageDropLoadsItemCurrent
    target: PcbAnalyzeVoltageDropLoadsItemTarget

class PcbAnalyzeVoltageDropLoadsItemCurrent(TypedDict):
    unit: Literal["A"]
    value: str

class PcbAnalyzeVoltageDropLoadsItemTarget(TypedDict):
    footprint: str
    pad: str

class PcbAnalyzeVoltageDropMaxDrop(TypedDict):
    unit: Literal["V"]
    value: str

class PcbAnalyzeVoltageDropSource(TypedDict):
    footprint: str
    pad: str

class PcbAnalyzeVoltageDropTargetDerived(TypedDict):
    anchor: PcbAnalyzeVoltageDropTargetDerivedAnchor
    kind: Literal["derived"]

class PcbAnalyzeVoltageDropTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: PcbAnalyzeVoltageDropTargetDerivedAnchorScope
    terminal: str

class PcbAnalyzeVoltageDropTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbAnalyzeVoltageDropTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: PcbAnalyzeVoltageDropTargetPersistentScope

class PcbAnalyzeVoltageDropTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbAnalyzeVoltageDropTemperatureRise(TypedDict):
    unit: Literal["K"]
    value: str

class PcbCopyItems(TypedDict):
    drawings: NotRequired[list[str]]
    footprints: NotRequired[list[str]]
    tracks: NotRequired[list[str]]
    vias: NotRequired[list[str]]
    zones: NotRequired[list[str]]

class PcbCreateBoardSetup(TypedDict):
    layers: list[PcbCreateBoardSetupLayersItem]
    materials: NotRequired[list[PcbCreateBoardSetupMaterialsItem]]
    stackup: PcbCreateBoardSetupStackup

class PcbCreateBoardSetupLayersItem(TypedDict):
    id: str
    name: str
    purpose: Literal["adhesive", "copper", "courtyard", "fabrication", "mask", "mechanical", "outline", "paste", "silkscreen", "user"]
    side: NotRequired[Literal["back", "front"]]

class PcbCreateBoardSetupMaterialsItem(TypedDict):
    cte: NotRequired[list[PcbCreateBoardSetupMaterialsItemCteItem]]
    cti: NotRequired[list[PcbCreateBoardSetupMaterialsItemCtiItemWithCtiV | PcbCreateBoardSetupMaterialsItemCtiItemWithMaterialGroup]]
    dielectric: NotRequired[list[PcbCreateBoardSetupMaterialsItemDielectricItemWithDfMillionths | PcbCreateBoardSetupMaterialsItemDielectricItemWithDkMillionths]]
    dielectric_strength: NotRequired[list[PcbCreateBoardSetupMaterialsItemDielectricStrengthItem]]
    family: NotRequired[str]
    id: str
    manufacturer: NotRequired[str]
    name: str
    product: NotRequired[str]
    revision: int
    source: NotRequired[PcbCreateBoardSetupMaterialsItemSource]
    tg: NotRequired[list[PcbCreateBoardSetupMaterialsItemTgItem]]
    thermal_conductivity: NotRequired[list[PcbCreateBoardSetupMaterialsItemThermalConductivityItem]]

class PcbCreateBoardSetupMaterialsItemCteItem(TypedDict):
    """Dependent required: `from_milli_c` requires `to_milli_c`; `to_milli_c` requires `from_milli_c`."""
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cte_ppb_per_k: int
    from_milli_c: NotRequired[int]
    method: NotRequired[str]
    region: NotRequired[Literal["above_tg", "below_tg"]]
    source: PcbCreateBoardSetupMaterialsItemCteItemSource
    to_milli_c: NotRequired[int]

class PcbCreateBoardSetupMaterialsItemCteItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbCreateBoardSetupMaterialsItemCtiItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbCreateBoardSetupMaterialsItemCtiItemWithCtiV(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cti_v: int
    material_group: NotRequired[Literal["I", "II", "IIIa", "IIIb"]]
    method: NotRequired[str]
    source: PcbCreateBoardSetupMaterialsItemCtiItemSource

class PcbCreateBoardSetupMaterialsItemCtiItemWithMaterialGroup(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cti_v: NotRequired[int]
    material_group: Literal["I", "II", "IIIa", "IIIb"]
    method: NotRequired[str]
    source: PcbCreateBoardSetupMaterialsItemCtiItemSource

class PcbCreateBoardSetupMaterialsItemDielectricItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbCreateBoardSetupMaterialsItemDielectricItemWithDfMillionths(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    df_millionths: int
    dk_millionths: NotRequired[int]
    frequency_hz: NotRequired[int]
    glass_construction: NotRequired[str]
    method: NotRequired[str]
    resin_content_ppm: NotRequired[int]
    source: PcbCreateBoardSetupMaterialsItemDielectricItemSource
    specimen_thickness_nm: NotRequired[int]
    temperature_milli_c: NotRequired[int]
    value_kind: NotRequired[Literal["design", "test"]]

class PcbCreateBoardSetupMaterialsItemDielectricItemWithDkMillionths(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    df_millionths: NotRequired[int]
    dk_millionths: int
    frequency_hz: NotRequired[int]
    glass_construction: NotRequired[str]
    method: NotRequired[str]
    resin_content_ppm: NotRequired[int]
    source: PcbCreateBoardSetupMaterialsItemDielectricItemSource
    specimen_thickness_nm: NotRequired[int]
    temperature_milli_c: NotRequired[int]
    value_kind: NotRequired[Literal["design", "test"]]

class PcbCreateBoardSetupMaterialsItemDielectricStrengthItem(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    breakdown_v: int
    method: NotRequired[str]
    source: PcbCreateBoardSetupMaterialsItemDielectricStrengthItemSource
    specimen_thickness_nm: int

class PcbCreateBoardSetupMaterialsItemDielectricStrengthItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbCreateBoardSetupMaterialsItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbCreateBoardSetupMaterialsItemTgItem(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    method: Literal["dma", "dsc", "tma"]
    source: PcbCreateBoardSetupMaterialsItemTgItemSource
    temperature_milli_c: int
    test_standard: NotRequired[str]

class PcbCreateBoardSetupMaterialsItemTgItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbCreateBoardSetupMaterialsItemThermalConductivityItem(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    conductivity_mw_per_m_k: int
    method: NotRequired[str]
    source: PcbCreateBoardSetupMaterialsItemThermalConductivityItemSource
    temperature_milli_c: NotRequired[int]

class PcbCreateBoardSetupMaterialsItemThermalConductivityItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbCreateBoardSetupStackup(TypedDict):
    declared_minimum_thickness_nm: NotRequired[int]
    finished_thickness_nm: NotRequired[int]
    finished_thickness_tolerance_nm: NotRequired[int]
    id: str
    layer_groups: NotRequired[list[PcbCreateBoardSetupStackupLayerGroupsItem]]
    strata: list[PcbCreateBoardSetupStackupStrataItemCopper | PcbCreateBoardSetupStackupStrataItemDielectric]

class PcbCreateBoardSetupStackupLayerGroupsItem(TypedDict):
    id: str
    layers: list[str]
    name: str

class PcbCreateBoardSetupStackupStrataItemCopper(TypedDict):
    base_copper: NotRequired[PcbCreateBoardSetupStackupStrataItemCopperBaseCopper]
    kind: Literal["copper"]
    layer: str
    role: NotRequired[Literal["mixed", "plane", "signal"]]
    thickness_basis: NotRequired[Literal["minimum", "nominal"]]
    thickness_nm: NotRequired[int]
    thickness_tolerance_nm: NotRequired[int]

class PcbCreateBoardSetupStackupStrataItemCopperBaseCopper(TypedDict):
    thickness_nm: NotRequired[int]
    weight_milli_oz: NotRequired[int]

class PcbCreateBoardSetupStackupStrataItemDielectric(TypedDict):
    construction: NotRequired[PcbCreateBoardSetupStackupStrataItemDielectricConstructionCore | PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepreg]
    id: str
    kind: Literal["dielectric"]
    material: NotRequired[str]
    thickness_nm: NotRequired[int]
    thickness_tolerance_nm: NotRequired[int]

class PcbCreateBoardSetupStackupStrataItemDielectricConstructionCore(TypedDict):
    glass_construction: NotRequired[str]
    kind: Literal["core"]
    material: NotRequired[PcbCreateBoardSetupStackupStrataItemDielectricConstructionCoreMaterial]

class PcbCreateBoardSetupStackupStrataItemDielectricConstructionCoreMaterial(TypedDict):
    id: str
    revision: int

class PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepreg(TypedDict):
    kind: Literal["prepreg"]
    plies: list[PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepregPliesItem]

class PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepregPliesItem(TypedDict):
    glass_style: NotRequired[str]
    id: str
    material: NotRequired[PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial]
    nominal_thickness_nm: NotRequired[int]
    resin_content_ppm: NotRequired[int]

class PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial(TypedDict):
    id: str
    revision: int

class PcbCreateBoardSilkscreen(TypedDict):
    pad_clearance_nm: int
    stroke_width_nm: int
    text_height_nm: int

class PcbCutItems(TypedDict):
    drawings: NotRequired[list[str]]
    footprints: NotRequired[list[str]]
    tracks: NotRequired[list[str]]
    vias: NotRequired[list[str]]
    zones: NotRequired[list[str]]

class PcbDeleteItemsItems(TypedDict):
    drawings: NotRequired[list[str]]
    footprints: NotRequired[list[str]]
    tracks: NotRequired[list[str]]
    vias: NotRequired[list[str]]
    zones: NotRequired[list[str]]

class PcbEditRelationEdit(TypedDict):
    label: NotRequired[PcbEditRelationEditLabel | None]
    repick: NotRequired[PcbEditRelationEditRepick]
    suppressed: NotRequired[bool]

class PcbEditRelationEditLabel(TypedDict):
    x_nm: int
    y_nm: int

class PcbEditRelationEditRepick(TypedDict):
    kind: Literal["align_h", "align_v", "aligned", "gap", "horizontal", "point_edge", "vertical"]
    label: NotRequired[PcbEditRelationEditRepickLabel | None]
    refs: list[PcbEditRelationEditRepickRefsItemBoardOrigin | PcbEditRelationEditRepickRefsItemCourtyardEdge | PcbEditRelationEditRepickRefsItemFpOrigin | PcbEditRelationEditRepickRefsItemPadCenter | PcbEditRelationEditRepickRefsItemPadCorner | PcbEditRelationEditRepickRefsItemPadEdge]
    suppressed: NotRequired[bool]

class PcbEditRelationEditRepickLabel(TypedDict):
    x_nm: int
    y_nm: int

class PcbEditRelationEditRepickRefsItemBoardOrigin(TypedDict):
    tag: Literal["board.origin"]

PcbEditRelationEditRepickRefsItemCourtyardEdge = TypedDict(
    "PcbEditRelationEditRepickRefsItemCourtyardEdge",
    {
        "def": PcbEditRelationEditRepickRefsItemCourtyardEdgeDefGenericThroughHole2 | PcbEditRelationEditRepickRefsItemCourtyardEdgeDefVariant1,
        "fp": int,
        "rect": int,
        "side": Literal["bottom", "left", "right", "top"],
        "tag": Literal["courtyard.edge"],
    },
)

class PcbEditRelationEditRepickRefsItemCourtyardEdgeDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbEditRelationEditRepickRefsItemCourtyardEdgeDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbEditRelationEditRepickRefsItemFpOrigin = TypedDict(
    "PcbEditRelationEditRepickRefsItemFpOrigin",
    {
        "def": PcbEditRelationEditRepickRefsItemFpOriginDefGenericThroughHole2 | PcbEditRelationEditRepickRefsItemFpOriginDefVariant1,
        "fp": int,
        "tag": Literal["fp.origin"],
    },
)

class PcbEditRelationEditRepickRefsItemFpOriginDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbEditRelationEditRepickRefsItemFpOriginDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbEditRelationEditRepickRefsItemPadCenter = TypedDict(
    "PcbEditRelationEditRepickRefsItemPadCenter",
    {
        "def": PcbEditRelationEditRepickRefsItemPadCenterDefGenericThroughHole2 | PcbEditRelationEditRepickRefsItemPadCenterDefVariant1,
        "fp": int,
        "pad": str,
        "tag": Literal["pad.center"],
    },
)

class PcbEditRelationEditRepickRefsItemPadCenterDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbEditRelationEditRepickRefsItemPadCenterDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbEditRelationEditRepickRefsItemPadCorner = TypedDict(
    "PcbEditRelationEditRepickRefsItemPadCorner",
    {
        "corner": Literal["ll", "lr", "ul", "ur"],
        "def": PcbEditRelationEditRepickRefsItemPadCornerDefGenericThroughHole2 | PcbEditRelationEditRepickRefsItemPadCornerDefVariant1,
        "fp": int,
        "pad": str,
        "tag": Literal["pad.corner"],
    },
)

class PcbEditRelationEditRepickRefsItemPadCornerDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbEditRelationEditRepickRefsItemPadCornerDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbEditRelationEditRepickRefsItemPadEdge = TypedDict(
    "PcbEditRelationEditRepickRefsItemPadEdge",
    {
        "def": PcbEditRelationEditRepickRefsItemPadEdgeDefGenericThroughHole2 | PcbEditRelationEditRepickRefsItemPadEdgeDefVariant1,
        "fp": int,
        "pad": str,
        "side": Literal["bottom", "left", "right", "top"],
        "tag": Literal["pad.edge"],
    },
)

class PcbEditRelationEditRepickRefsItemPadEdgeDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbEditRelationEditRepickRefsItemPadEdgeDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

class PcbEditTeardropsEdits(TypedDict):
    add: list[PcbEditTeardropsEditsAddItem]
    remove: list[str]

class PcbEditTeardropsEditsAddItem(TypedDict):
    id: str
    parameters: PcbEditTeardropsEditsAddItemParameters
    track: str
    via: str

class PcbEditTeardropsEditsAddItemParameters(TypedDict):
    length: PcbEditTeardropsEditsAddItemParametersLengthNanometres | PcbEditTeardropsEditsAddItemParametersLengthPercent
    max_length_nm: NotRequired[int | None]
    max_width_nm: NotRequired[int | None]
    width_pct: int

class PcbEditTeardropsEditsAddItemParametersLengthNanometres(TypedDict):
    nanometres: int

class PcbEditTeardropsEditsAddItemParametersLengthPercent(TypedDict):
    percent: int

class PcbExportFabricationConfigurationAssemblyProfile(TypedDict):
    profile: str
    revision: int

class PcbExportFabricationConfigurationGerberLayers(TypedDict):
    assembly_layers: NotRequired[bool]
    assembly_profile: NotRequired[PcbExportFabricationConfigurationAssemblyProfile]
    board: str
    drill: bool
    file_stem: str
    gerber_layers: list[str]
    name: str
    origin: NotRequired[PcbExportFabricationConfigurationOriginBoardZero | PcbExportFabricationConfigurationOriginOutlineLowerLeft | PcbExportFabricationConfigurationOriginPoint]
    units: Literal["in", "mm"]

class PcbExportFabricationConfigurationOriginBoardZero(TypedDict):
    kind: Literal["board_zero"]

class PcbExportFabricationConfigurationOriginOutlineLowerLeft(TypedDict):
    kind: Literal["outline_lower_left"]

class PcbExportFabricationConfigurationOriginPoint(TypedDict):
    kind: Literal["point"]
    x_nm: int
    y_nm: int

class PcbExportFabricationConfigurationWithDrillTrue(TypedDict):
    assembly_layers: NotRequired[bool]
    assembly_profile: NotRequired[PcbExportFabricationConfigurationAssemblyProfile]
    board: str
    drill: Literal[True]
    file_stem: str
    gerber_layers: list[str]
    name: str
    origin: NotRequired[PcbExportFabricationConfigurationOriginBoardZero | PcbExportFabricationConfigurationOriginOutlineLowerLeft | PcbExportFabricationConfigurationOriginPoint]
    units: Literal["in", "mm"]

class PcbInitializeBoardSetupSetup(TypedDict):
    layers: list[PcbInitializeBoardSetupSetupLayersItem]
    materials: NotRequired[list[PcbInitializeBoardSetupSetupMaterialsItem]]
    stackup: PcbInitializeBoardSetupSetupStackup

class PcbInitializeBoardSetupSetupLayersItem(TypedDict):
    id: str
    name: str
    purpose: Literal["adhesive", "copper", "courtyard", "fabrication", "mask", "mechanical", "outline", "paste", "silkscreen", "user"]
    side: NotRequired[Literal["back", "front"]]

class PcbInitializeBoardSetupSetupMaterialsItem(TypedDict):
    cte: NotRequired[list[PcbInitializeBoardSetupSetupMaterialsItemCteItem]]
    cti: NotRequired[list[PcbInitializeBoardSetupSetupMaterialsItemCtiItemWithCtiV | PcbInitializeBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup]]
    dielectric: NotRequired[list[PcbInitializeBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths | PcbInitializeBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths]]
    dielectric_strength: NotRequired[list[PcbInitializeBoardSetupSetupMaterialsItemDielectricStrengthItem]]
    family: NotRequired[str]
    id: str
    manufacturer: NotRequired[str]
    name: str
    product: NotRequired[str]
    revision: int
    source: NotRequired[PcbInitializeBoardSetupSetupMaterialsItemSource]
    tg: NotRequired[list[PcbInitializeBoardSetupSetupMaterialsItemTgItem]]
    thermal_conductivity: NotRequired[list[PcbInitializeBoardSetupSetupMaterialsItemThermalConductivityItem]]

class PcbInitializeBoardSetupSetupMaterialsItemCteItem(TypedDict):
    """Dependent required: `from_milli_c` requires `to_milli_c`; `to_milli_c` requires `from_milli_c`."""
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cte_ppb_per_k: int
    from_milli_c: NotRequired[int]
    method: NotRequired[str]
    region: NotRequired[Literal["above_tg", "below_tg"]]
    source: PcbInitializeBoardSetupSetupMaterialsItemCteItemSource
    to_milli_c: NotRequired[int]

class PcbInitializeBoardSetupSetupMaterialsItemCteItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbInitializeBoardSetupSetupMaterialsItemCtiItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbInitializeBoardSetupSetupMaterialsItemCtiItemWithCtiV(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cti_v: int
    material_group: NotRequired[Literal["I", "II", "IIIa", "IIIb"]]
    method: NotRequired[str]
    source: PcbInitializeBoardSetupSetupMaterialsItemCtiItemSource

class PcbInitializeBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cti_v: NotRequired[int]
    material_group: Literal["I", "II", "IIIa", "IIIb"]
    method: NotRequired[str]
    source: PcbInitializeBoardSetupSetupMaterialsItemCtiItemSource

class PcbInitializeBoardSetupSetupMaterialsItemDielectricItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbInitializeBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    df_millionths: int
    dk_millionths: NotRequired[int]
    frequency_hz: NotRequired[int]
    glass_construction: NotRequired[str]
    method: NotRequired[str]
    resin_content_ppm: NotRequired[int]
    source: PcbInitializeBoardSetupSetupMaterialsItemDielectricItemSource
    specimen_thickness_nm: NotRequired[int]
    temperature_milli_c: NotRequired[int]
    value_kind: NotRequired[Literal["design", "test"]]

class PcbInitializeBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    df_millionths: NotRequired[int]
    dk_millionths: int
    frequency_hz: NotRequired[int]
    glass_construction: NotRequired[str]
    method: NotRequired[str]
    resin_content_ppm: NotRequired[int]
    source: PcbInitializeBoardSetupSetupMaterialsItemDielectricItemSource
    specimen_thickness_nm: NotRequired[int]
    temperature_milli_c: NotRequired[int]
    value_kind: NotRequired[Literal["design", "test"]]

class PcbInitializeBoardSetupSetupMaterialsItemDielectricStrengthItem(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    breakdown_v: int
    method: NotRequired[str]
    source: PcbInitializeBoardSetupSetupMaterialsItemDielectricStrengthItemSource
    specimen_thickness_nm: int

class PcbInitializeBoardSetupSetupMaterialsItemDielectricStrengthItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbInitializeBoardSetupSetupMaterialsItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbInitializeBoardSetupSetupMaterialsItemTgItem(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    method: Literal["dma", "dsc", "tma"]
    source: PcbInitializeBoardSetupSetupMaterialsItemTgItemSource
    temperature_milli_c: int
    test_standard: NotRequired[str]

class PcbInitializeBoardSetupSetupMaterialsItemTgItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbInitializeBoardSetupSetupMaterialsItemThermalConductivityItem(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    conductivity_mw_per_m_k: int
    method: NotRequired[str]
    source: PcbInitializeBoardSetupSetupMaterialsItemThermalConductivityItemSource
    temperature_milli_c: NotRequired[int]

class PcbInitializeBoardSetupSetupMaterialsItemThermalConductivityItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbInitializeBoardSetupSetupStackup(TypedDict):
    declared_minimum_thickness_nm: NotRequired[int]
    finished_thickness_nm: NotRequired[int]
    finished_thickness_tolerance_nm: NotRequired[int]
    id: str
    layer_groups: NotRequired[list[PcbInitializeBoardSetupSetupStackupLayerGroupsItem]]
    strata: list[PcbInitializeBoardSetupSetupStackupStrataItemCopper | PcbInitializeBoardSetupSetupStackupStrataItemDielectric]

class PcbInitializeBoardSetupSetupStackupLayerGroupsItem(TypedDict):
    id: str
    layers: list[str]
    name: str

class PcbInitializeBoardSetupSetupStackupStrataItemCopper(TypedDict):
    base_copper: NotRequired[PcbInitializeBoardSetupSetupStackupStrataItemCopperBaseCopper]
    kind: Literal["copper"]
    layer: str
    role: NotRequired[Literal["mixed", "plane", "signal"]]
    thickness_basis: NotRequired[Literal["minimum", "nominal"]]
    thickness_nm: NotRequired[int]
    thickness_tolerance_nm: NotRequired[int]

class PcbInitializeBoardSetupSetupStackupStrataItemCopperBaseCopper(TypedDict):
    thickness_nm: NotRequired[int]
    weight_milli_oz: NotRequired[int]

class PcbInitializeBoardSetupSetupStackupStrataItemDielectric(TypedDict):
    construction: NotRequired[PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionCore | PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg]
    id: str
    kind: Literal["dielectric"]
    material: NotRequired[str]
    thickness_nm: NotRequired[int]
    thickness_tolerance_nm: NotRequired[int]

class PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionCore(TypedDict):
    glass_construction: NotRequired[str]
    kind: Literal["core"]
    material: NotRequired[PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial]

class PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial(TypedDict):
    id: str
    revision: int

class PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg(TypedDict):
    kind: Literal["prepreg"]
    plies: list[PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem]

class PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem(TypedDict):
    glass_style: NotRequired[str]
    id: str
    material: NotRequired[PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial]
    nominal_thickness_nm: NotRequired[int]
    resin_content_ppm: NotRequired[int]

class PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial(TypedDict):
    id: str
    revision: int

class PcbInitializeBoardSetupSilkscreen(TypedDict):
    pad_clearance_nm: int
    stroke_width_nm: int
    text_height_nm: int

class PcbInspectRegionBounds(TypedDict):
    max: PcbInspectRegionBoundsMax
    min: PcbInspectRegionBoundsMin

class PcbInspectRegionBoundsMax(TypedDict):
    x_nm: int
    y_nm: int

class PcbInspectRegionBoundsMin(TypedDict):
    x_nm: int
    y_nm: int

class PcbInspectZoneFillRegion(TypedDict):
    max_x_nm: int
    max_y_nm: int
    min_x_nm: int
    min_y_nm: int

class PcbMeasureRoutesFrom(TypedDict):
    footprint: str
    pad: str

class PcbMeasureRoutesTargetDerived(TypedDict):
    anchor: PcbMeasureRoutesTargetDerivedAnchor
    kind: Literal["derived"]

class PcbMeasureRoutesTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: PcbMeasureRoutesTargetDerivedAnchorScope
    terminal: str

class PcbMeasureRoutesTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbMeasureRoutesTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: PcbMeasureRoutesTargetPersistentScope

class PcbMeasureRoutesTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbMeasureRoutesTo(TypedDict):
    footprint: str
    pad: str

class PcbMoveItemsItems(TypedDict):
    drawings: NotRequired[list[str]]
    footprints: NotRequired[list[str]]
    tracks: NotRequired[list[str]]
    vias: NotRequired[list[str]]
    zones: NotRequired[list[str]]

class PcbPasteSchematicTargetsValue(TypedDict):
    at: PcbPasteSchematicTargetsValueAt
    sheet: str

class PcbPasteSchematicTargetsValueAt(TypedDict):
    x_nm: int
    y_nm: int

class PcbPlanRouteFixedItemSegment(TypedDict):
    end: PcbPlanRouteFixedItemSegmentEnd
    kind: Literal["segment"]
    layer: str
    start: PcbPlanRouteFixedItemSegmentStart
    width_nm: int

class PcbPlanRouteFixedItemSegmentEnd(TypedDict):
    x_nm: int
    y_nm: int

class PcbPlanRouteFixedItemSegmentStart(TypedDict):
    x_nm: int
    y_nm: int

class PcbPlanRouteFixedItemVia(TypedDict):
    at: PcbPlanRouteFixedItemViaAt
    diameter_nm: int
    kind: Literal["via"]

class PcbPlanRouteFixedItemViaAt(TypedDict):
    x_nm: int
    y_nm: int

class PcbPlanRouteFrom(TypedDict):
    x_nm: int
    y_nm: int

class PcbPlanRoutePreviousItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbPlanRouteTo(TypedDict):
    x_nm: int
    y_nm: int

class PcbPreviewBoardSetupSetup(TypedDict):
    layers: list[PcbPreviewBoardSetupSetupLayersItem]
    materials: NotRequired[list[PcbPreviewBoardSetupSetupMaterialsItem]]
    stackup: PcbPreviewBoardSetupSetupStackup

class PcbPreviewBoardSetupSetupLayersItem(TypedDict):
    id: str
    name: str
    purpose: Literal["adhesive", "copper", "courtyard", "fabrication", "mask", "mechanical", "outline", "paste", "silkscreen", "user"]
    side: NotRequired[Literal["back", "front"]]

class PcbPreviewBoardSetupSetupMaterialsItem(TypedDict):
    cte: NotRequired[list[PcbPreviewBoardSetupSetupMaterialsItemCteItem]]
    cti: NotRequired[list[PcbPreviewBoardSetupSetupMaterialsItemCtiItemWithCtiV | PcbPreviewBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup]]
    dielectric: NotRequired[list[PcbPreviewBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths | PcbPreviewBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths]]
    dielectric_strength: NotRequired[list[PcbPreviewBoardSetupSetupMaterialsItemDielectricStrengthItem]]
    family: NotRequired[str]
    id: str
    manufacturer: NotRequired[str]
    name: str
    product: NotRequired[str]
    revision: int
    source: NotRequired[PcbPreviewBoardSetupSetupMaterialsItemSource]
    tg: NotRequired[list[PcbPreviewBoardSetupSetupMaterialsItemTgItem]]
    thermal_conductivity: NotRequired[list[PcbPreviewBoardSetupSetupMaterialsItemThermalConductivityItem]]

class PcbPreviewBoardSetupSetupMaterialsItemCteItem(TypedDict):
    """Dependent required: `from_milli_c` requires `to_milli_c`; `to_milli_c` requires `from_milli_c`."""
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cte_ppb_per_k: int
    from_milli_c: NotRequired[int]
    method: NotRequired[str]
    region: NotRequired[Literal["above_tg", "below_tg"]]
    source: PcbPreviewBoardSetupSetupMaterialsItemCteItemSource
    to_milli_c: NotRequired[int]

class PcbPreviewBoardSetupSetupMaterialsItemCteItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbPreviewBoardSetupSetupMaterialsItemCtiItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbPreviewBoardSetupSetupMaterialsItemCtiItemWithCtiV(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cti_v: int
    material_group: NotRequired[Literal["I", "II", "IIIa", "IIIb"]]
    method: NotRequired[str]
    source: PcbPreviewBoardSetupSetupMaterialsItemCtiItemSource

class PcbPreviewBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cti_v: NotRequired[int]
    material_group: Literal["I", "II", "IIIa", "IIIb"]
    method: NotRequired[str]
    source: PcbPreviewBoardSetupSetupMaterialsItemCtiItemSource

class PcbPreviewBoardSetupSetupMaterialsItemDielectricItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbPreviewBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    df_millionths: int
    dk_millionths: NotRequired[int]
    frequency_hz: NotRequired[int]
    glass_construction: NotRequired[str]
    method: NotRequired[str]
    resin_content_ppm: NotRequired[int]
    source: PcbPreviewBoardSetupSetupMaterialsItemDielectricItemSource
    specimen_thickness_nm: NotRequired[int]
    temperature_milli_c: NotRequired[int]
    value_kind: NotRequired[Literal["design", "test"]]

class PcbPreviewBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    df_millionths: NotRequired[int]
    dk_millionths: int
    frequency_hz: NotRequired[int]
    glass_construction: NotRequired[str]
    method: NotRequired[str]
    resin_content_ppm: NotRequired[int]
    source: PcbPreviewBoardSetupSetupMaterialsItemDielectricItemSource
    specimen_thickness_nm: NotRequired[int]
    temperature_milli_c: NotRequired[int]
    value_kind: NotRequired[Literal["design", "test"]]

class PcbPreviewBoardSetupSetupMaterialsItemDielectricStrengthItem(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    breakdown_v: int
    method: NotRequired[str]
    source: PcbPreviewBoardSetupSetupMaterialsItemDielectricStrengthItemSource
    specimen_thickness_nm: int

class PcbPreviewBoardSetupSetupMaterialsItemDielectricStrengthItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbPreviewBoardSetupSetupMaterialsItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbPreviewBoardSetupSetupMaterialsItemTgItem(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    method: Literal["dma", "dsc", "tma"]
    source: PcbPreviewBoardSetupSetupMaterialsItemTgItemSource
    temperature_milli_c: int
    test_standard: NotRequired[str]

class PcbPreviewBoardSetupSetupMaterialsItemTgItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbPreviewBoardSetupSetupMaterialsItemThermalConductivityItem(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    conductivity_mw_per_m_k: int
    method: NotRequired[str]
    source: PcbPreviewBoardSetupSetupMaterialsItemThermalConductivityItemSource
    temperature_milli_c: NotRequired[int]

class PcbPreviewBoardSetupSetupMaterialsItemThermalConductivityItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbPreviewBoardSetupSetupStackup(TypedDict):
    declared_minimum_thickness_nm: NotRequired[int]
    finished_thickness_nm: NotRequired[int]
    finished_thickness_tolerance_nm: NotRequired[int]
    id: str
    layer_groups: NotRequired[list[PcbPreviewBoardSetupSetupStackupLayerGroupsItem]]
    strata: list[PcbPreviewBoardSetupSetupStackupStrataItemCopper | PcbPreviewBoardSetupSetupStackupStrataItemDielectric]

class PcbPreviewBoardSetupSetupStackupLayerGroupsItem(TypedDict):
    id: str
    layers: list[str]
    name: str

class PcbPreviewBoardSetupSetupStackupStrataItemCopper(TypedDict):
    base_copper: NotRequired[PcbPreviewBoardSetupSetupStackupStrataItemCopperBaseCopper]
    kind: Literal["copper"]
    layer: str
    role: NotRequired[Literal["mixed", "plane", "signal"]]
    thickness_basis: NotRequired[Literal["minimum", "nominal"]]
    thickness_nm: NotRequired[int]
    thickness_tolerance_nm: NotRequired[int]

class PcbPreviewBoardSetupSetupStackupStrataItemCopperBaseCopper(TypedDict):
    thickness_nm: NotRequired[int]
    weight_milli_oz: NotRequired[int]

class PcbPreviewBoardSetupSetupStackupStrataItemDielectric(TypedDict):
    construction: NotRequired[PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionCore | PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg]
    id: str
    kind: Literal["dielectric"]
    material: NotRequired[str]
    thickness_nm: NotRequired[int]
    thickness_tolerance_nm: NotRequired[int]

class PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionCore(TypedDict):
    glass_construction: NotRequired[str]
    kind: Literal["core"]
    material: NotRequired[PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial]

class PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial(TypedDict):
    id: str
    revision: int

class PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg(TypedDict):
    kind: Literal["prepreg"]
    plies: list[PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem]

class PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem(TypedDict):
    glass_style: NotRequired[str]
    id: str
    material: NotRequired[PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial]
    nominal_thickness_nm: NotRequired[int]
    resin_content_ppm: NotRequired[int]

class PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial(TypedDict):
    id: str
    revision: int

class PcbPreviewBoardSetupSilkscreen(TypedDict):
    pad_clearance_nm: int
    stroke_width_nm: int
    text_height_nm: int

class PcbPreviewRelationIntentPartSetSelection(TypedDict):
    command: Literal["part.set_selection"]
    params: PcbPreviewRelationIntentPartSetSelectionParams

class PcbPreviewRelationIntentPartSetSelectionParams(TypedDict):
    component: str
    manufacturer: NotRequired[PcbPreviewRelationIntentPartSetSelectionParamsManufacturer | None]
    manufacturer_digest: NotRequired[str]
    package: NotRequired[str | None]
    requirements: NotRequired[dict[str, PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueOneOf | PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRange | PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueVariant1]]

class PcbPreviewRelationIntentPartSetSelectionParamsManufacturer(TypedDict):
    id: str
    library: str
    revision: int

class PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueOneOf(TypedDict):
    operator: Literal["one_of"]
    values: list[PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueOneOfValuesItem]

class PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueOneOfValuesItem(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRange(TypedDict):
    maximum: PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRangeMaximum
    minimum: PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRangeMinimum
    operator: Literal["range"]

class PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRangeMaximum(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRangeMinimum(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueVariant1(TypedDict):
    operator: Literal["at_least", "at_most", "exact"]
    value: PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueVariant1Value

class PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueVariant1Value(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class PcbPreviewRelationIntentPcbAddDrawing(TypedDict):
    command: Literal["pcb.add_drawing"]
    params: PcbPreviewRelationIntentPcbAddDrawingParams

class PcbPreviewRelationIntentPcbAddDrawingParams(TypedDict):
    board: NotRequired[str]
    closed: bool
    filled: NotRequired[bool]
    layer: str
    points: list[PcbPreviewRelationIntentPcbAddDrawingParamsPointsItem]
    stroke_nm: NotRequired[int]
    text: NotRequired[PcbPreviewRelationIntentPcbAddDrawingParamsText]

class PcbPreviewRelationIntentPcbAddDrawingParamsPointsItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbPreviewRelationIntentPcbAddDrawingParamsText(TypedDict):
    content: str
    height_nm: int
    horizontal: Literal["end", "middle", "start"]
    mirrored: bool
    rotation_mdeg: int
    vertical: Literal["bottom", "middle", "top"]
    width_nm: int

class PcbPreviewRelationIntentPcbAlignFootprints(TypedDict):
    command: Literal["pcb.align_footprints"]
    params: PcbPreviewRelationIntentPcbAlignFootprintsParams

class PcbPreviewRelationIntentPcbAlignFootprintsParams(TypedDict):
    board: NotRequired[str]
    footprints: list[str]
    mode: Literal["bottom", "center_x", "center_y", "distribute_x", "distribute_y", "left", "right", "top"]
    pitch_nm: NotRequired[int]
    reference_footprint: NotRequired[str]

class PcbPreviewRelationIntentPcbAssignFootprint(TypedDict):
    command: Literal["pcb.assign_footprint"]
    params: PcbPreviewRelationIntentPcbAssignFootprintParams

class PcbPreviewRelationIntentPcbAssignFootprintParams(TypedDict):
    board: NotRequired[str]
    component: str
    definition: str
    definition_revision: int
    library: str
    mapping: dict[str, list[str] | str]
    unconnected_pads: NotRequired[list[str]]

class PcbPreviewRelationIntentPcbCut(TypedDict):
    command: Literal["pcb.cut"]
    params: PcbPreviewRelationIntentPcbCutParams

class PcbPreviewRelationIntentPcbCutParams(TypedDict):
    board: NotRequired[str]
    items: PcbPreviewRelationIntentPcbCutParamsItems

class PcbPreviewRelationIntentPcbCutParamsItems(TypedDict):
    drawings: NotRequired[list[str]]
    footprints: NotRequired[list[str]]
    tracks: NotRequired[list[str]]
    vias: NotRequired[list[str]]
    zones: NotRequired[list[str]]

class PcbPreviewRelationIntentPcbDeleteDrawing(TypedDict):
    command: Literal["pcb.delete_drawing"]
    params: PcbPreviewRelationIntentPcbDeleteDrawingParams

class PcbPreviewRelationIntentPcbDeleteDrawingParams(TypedDict):
    board: NotRequired[str]
    drawing: str

class PcbPreviewRelationIntentPcbDeleteFootprints(TypedDict):
    command: Literal["pcb.delete_footprints"]
    params: PcbPreviewRelationIntentPcbDeleteFootprintsParams

class PcbPreviewRelationIntentPcbDeleteFootprintsParams(TypedDict):
    board: NotRequired[str]
    footprints: list[str]

class PcbPreviewRelationIntentPcbDeleteItems(TypedDict):
    command: Literal["pcb.delete_items"]
    params: PcbPreviewRelationIntentPcbDeleteItemsParams

class PcbPreviewRelationIntentPcbDeleteItemsParams(TypedDict):
    board: NotRequired[str]
    items: PcbPreviewRelationIntentPcbDeleteItemsParamsItems

class PcbPreviewRelationIntentPcbDeleteItemsParamsItems(TypedDict):
    drawings: NotRequired[list[str]]
    footprints: NotRequired[list[str]]
    tracks: NotRequired[list[str]]
    vias: NotRequired[list[str]]
    zones: NotRequired[list[str]]

class PcbPreviewRelationIntentPcbMoveItems(TypedDict):
    command: Literal["pcb.move_items"]
    params: PcbPreviewRelationIntentPcbMoveItemsParams

class PcbPreviewRelationIntentPcbMoveItemsParams(TypedDict):
    board: NotRequired[str]
    dx_nm: int
    dy_nm: int
    items: PcbPreviewRelationIntentPcbMoveItemsParamsItems
    preserve_contacts: NotRequired[bool]

class PcbPreviewRelationIntentPcbMoveItemsParamsItems(TypedDict):
    drawings: NotRequired[list[str]]
    footprints: NotRequired[list[str]]
    tracks: NotRequired[list[str]]
    vias: NotRequired[list[str]]
    zones: NotRequired[list[str]]

class PcbPreviewRelationIntentPcbSetDrawing(TypedDict):
    command: Literal["pcb.set_drawing"]
    params: PcbPreviewRelationIntentPcbSetDrawingParams

class PcbPreviewRelationIntentPcbSetDrawingParams(TypedDict):
    board: NotRequired[str]
    closed: bool
    drawing: str
    filled: NotRequired[bool]
    points: list[PcbPreviewRelationIntentPcbSetDrawingParamsPointsItem]
    stroke_nm: NotRequired[int]
    text: NotRequired[PcbPreviewRelationIntentPcbSetDrawingParamsText]

class PcbPreviewRelationIntentPcbSetDrawingParamsPointsItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbPreviewRelationIntentPcbSetDrawingParamsText(TypedDict):
    content: str
    height_nm: int
    horizontal: Literal["end", "middle", "start"]
    mirrored: bool
    rotation_mdeg: int
    vertical: Literal["bottom", "middle", "top"]
    width_nm: int

class PcbPreviewRelationIntentPcbSetFootprintTransform(TypedDict):
    command: Literal["pcb.set_footprint_transform"]
    params: PcbPreviewRelationIntentPcbSetFootprintTransformParams

class PcbPreviewRelationIntentPcbSetFootprintTransformParams(TypedDict):
    board: NotRequired[str]
    footprint: str
    rotation: int
    side: NotRequired[Literal["back", "front"]]
    x_nm: int
    y_nm: int

class PcbPreviewRelationIntentPcbSetPadProperties(TypedDict):
    command: Literal["pcb.set_pad_properties"]
    params: PcbPreviewRelationIntentPcbSetPadPropertiesParams

class PcbPreviewRelationIntentPcbSetPadPropertiesParams(TypedDict):
    board: NotRequired[str]
    footprint: str
    pad: str
    properties: dict[str, Any] | None

class PcbPreviewRelationIntentPcbSetPlacementOrigin(TypedDict):
    command: Literal["pcb.set_placement_origin"]
    params: PcbPreviewRelationIntentPcbSetPlacementOriginParams

class PcbPreviewRelationIntentPcbSetPlacementOriginParams(TypedDict):
    board: str
    origin: PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginBoardZero | PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginOutlineLowerLeft | PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginPoint | None

class PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginBoardZero(TypedDict):
    kind: Literal["board_zero"]

class PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginOutlineLowerLeft(TypedDict):
    kind: Literal["outline_lower_left"]

class PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginPoint(TypedDict):
    kind: Literal["point"]
    x_nm: int
    y_nm: int

class PcbPreviewRelationIntentSchematicCut(TypedDict):
    command: Literal["schematic.cut"]
    params: PcbPreviewRelationIntentSchematicCutParams

class PcbPreviewRelationIntentSchematicCutParams(TypedDict):
    items: PcbPreviewRelationIntentSchematicCutParamsItems
    objects: NotRequired[list[str]]
    sheet: NotRequired[str]

class PcbPreviewRelationIntentSchematicCutParamsItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[PcbPreviewRelationIntentSchematicCutParamsItemsNoConnectsItemJunction | PcbPreviewRelationIntentSchematicCutParamsItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class PcbPreviewRelationIntentSchematicCutParamsItemsNoConnectsItemJunction(TypedDict):
    junction: str

class PcbPreviewRelationIntentSchematicCutParamsItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class PcbPreviewRelationIntentSchematicDeleteItems(TypedDict):
    command: Literal["schematic.delete_items"]
    params: PcbPreviewRelationIntentSchematicDeleteItemsParams

class PcbPreviewRelationIntentSchematicDeleteItemsParams(TypedDict):
    items: PcbPreviewRelationIntentSchematicDeleteItemsParamsItems
    sheet: NotRequired[str]

class PcbPreviewRelationIntentSchematicDeleteItemsParamsItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[PcbPreviewRelationIntentSchematicDeleteItemsParamsItemsNoConnectsItemJunction | PcbPreviewRelationIntentSchematicDeleteItemsParamsItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class PcbPreviewRelationIntentSchematicDeleteItemsParamsItemsNoConnectsItemJunction(TypedDict):
    junction: str

class PcbPreviewRelationIntentSchematicDeleteItemsParamsItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class PcbPreviewRelationIntentSchematicDeleteSymbol(TypedDict):
    command: Literal["schematic.delete_symbol"]
    params: PcbPreviewRelationIntentSchematicDeleteSymbolParams

class PcbPreviewRelationIntentSchematicDeleteSymbolParams(TypedDict):
    sheet: NotRequired[str]
    symbol: str

class PcbPreviewRelationIntentSheetDelete(TypedDict):
    command: Literal["sheet.delete"]
    params: PcbPreviewRelationIntentSheetDeleteParams

class PcbPreviewRelationIntentSheetDeleteParams(TypedDict):
    sheet: str

class PcbPreviewRelationRemapChoicesItem(TypedDict):
    choice: PcbPreviewRelationRemapChoicesItemChoiceCorrespond | PcbPreviewRelationRemapChoicesItemChoiceKeepLost | PcbPreviewRelationRemapChoicesItemChoiceRepick
    pick: Literal[0, 1]
    relation: str

class PcbPreviewRelationRemapChoicesItemChoiceCorrespond(TypedDict):
    kind: Literal["correspond"]

class PcbPreviewRelationRemapChoicesItemChoiceKeepLost(TypedDict):
    kind: Literal["keep_lost"]

class PcbPreviewRelationRemapChoicesItemChoiceRepick(TypedDict):
    kind: Literal["repick"]
    reference: PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceBoardOrigin | PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdge | PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOrigin | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenter | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCorner | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdge

class PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceBoardOrigin(TypedDict):
    tag: Literal["board.origin"]

PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdge = TypedDict(
    "PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdge",
    {
        "def": PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefGenericThroughHole2 | PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefVariant1,
        "fp": int,
        "rect": int,
        "side": Literal["bottom", "left", "right", "top"],
        "tag": Literal["courtyard.edge"],
    },
)

class PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOrigin = TypedDict(
    "PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOrigin",
    {
        "def": PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOriginDefGenericThroughHole2 | PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOriginDefVariant1,
        "fp": int,
        "tag": Literal["fp.origin"],
    },
)

class PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOriginDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOriginDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenter = TypedDict(
    "PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenter",
    {
        "def": PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenterDefGenericThroughHole2 | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenterDefVariant1,
        "fp": int,
        "pad": str,
        "tag": Literal["pad.center"],
    },
)

class PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenterDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenterDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCorner = TypedDict(
    "PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCorner",
    {
        "corner": Literal["ll", "lr", "ul", "ur"],
        "def": PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCornerDefGenericThroughHole2 | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCornerDefVariant1,
        "fp": int,
        "pad": str,
        "tag": Literal["pad.corner"],
    },
)

class PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCornerDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCornerDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdge = TypedDict(
    "PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdge",
    {
        "def": PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdgeDefGenericThroughHole2 | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdgeDefVariant1,
        "fp": int,
        "pad": str,
        "side": Literal["bottom", "left", "right", "top"],
        "tag": Literal["pad.edge"],
    },
)

class PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdgeDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdgeDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

class PcbPreviewUpdateRemapChoicesItem(TypedDict):
    choice: PcbPreviewUpdateRemapChoicesItemChoiceCorrespond | PcbPreviewUpdateRemapChoicesItemChoiceKeepLost | PcbPreviewUpdateRemapChoicesItemChoiceRepick
    pick: Literal[0, 1]
    relation: str

class PcbPreviewUpdateRemapChoicesItemChoiceCorrespond(TypedDict):
    kind: Literal["correspond"]

class PcbPreviewUpdateRemapChoicesItemChoiceKeepLost(TypedDict):
    kind: Literal["keep_lost"]

class PcbPreviewUpdateRemapChoicesItemChoiceRepick(TypedDict):
    kind: Literal["repick"]
    reference: PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceBoardOrigin | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdge | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOrigin | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenter | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCorner | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdge

class PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceBoardOrigin(TypedDict):
    tag: Literal["board.origin"]

PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdge = TypedDict(
    "PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdge",
    {
        "def": PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefGenericThroughHole2 | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefVariant1,
        "fp": int,
        "rect": int,
        "side": Literal["bottom", "left", "right", "top"],
        "tag": Literal["courtyard.edge"],
    },
)

class PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOrigin = TypedDict(
    "PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOrigin",
    {
        "def": PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOriginDefGenericThroughHole2 | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOriginDefVariant1,
        "fp": int,
        "tag": Literal["fp.origin"],
    },
)

class PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOriginDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOriginDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenter = TypedDict(
    "PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenter",
    {
        "def": PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenterDefGenericThroughHole2 | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenterDefVariant1,
        "fp": int,
        "pad": str,
        "tag": Literal["pad.center"],
    },
)

class PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenterDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenterDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCorner = TypedDict(
    "PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCorner",
    {
        "corner": Literal["ll", "lr", "ul", "ur"],
        "def": PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCornerDefGenericThroughHole2 | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCornerDefVariant1,
        "fp": int,
        "pad": str,
        "tag": Literal["pad.corner"],
    },
)

class PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCornerDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCornerDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdge = TypedDict(
    "PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdge",
    {
        "def": PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdgeDefGenericThroughHole2 | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdgeDefVariant1,
        "fp": int,
        "pad": str,
        "side": Literal["bottom", "left", "right", "top"],
        "tag": Literal["pad.edge"],
    },
)

class PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdgeDefGenericThroughHole2(TypedDict):
    id: Literal["generic-through-hole-2"]
    revision: Literal[1]

class PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdgeDefVariant1(TypedDict):
    id: str
    library: str
    revision: int

class PcbReshapeTracksTracksItem(TypedDict):
    bends: NotRequired[list[PcbReshapeTracksTracksItemBendsItem]]
    end: PcbReshapeTracksTracksItemEnd
    start: PcbReshapeTracksTracksItemStart
    track: str

class PcbReshapeTracksTracksItemBendsItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbReshapeTracksTracksItemEnd(TypedDict):
    x_nm: int
    y_nm: int

class PcbReshapeTracksTracksItemStart(TypedDict):
    x_nm: int
    y_nm: int

class PcbRouteQualityReportRegion(TypedDict):
    max_x_nm: int
    max_y_nm: int
    min_x_nm: int
    min_y_nm: int

class PcbRouteQualityReportTargetDerived(TypedDict):
    anchor: PcbRouteQualityReportTargetDerivedAnchor
    kind: Literal["derived"]

class PcbRouteQualityReportTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: PcbRouteQualityReportTargetDerivedAnchorScope
    terminal: str

class PcbRouteQualityReportTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbRouteQualityReportTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: PcbRouteQualityReportTargetPersistentScope

class PcbRouteQualityReportTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbRouteRulesAt(TypedDict):
    x_nm: int
    y_nm: int

class PcbSetArcTracksArcsItem(TypedDict):
    center: PcbSetArcTracksArcsItemCenter
    connected_to_pad: NotRequired[Any]
    direction: Literal["clockwise", "counterclockwise"]
    end: PcbSetArcTracksArcsItemEnd
    geometry_error: NotRequired[Any]
    id: str
    layer: str
    net: NotRequired[Any]
    net_id: NotRequired[Any]
    net_status: NotRequired[Any]
    start: PcbSetArcTracksArcsItemStart
    width_nm: int

class PcbSetArcTracksArcsItemCenter(TypedDict):
    x_nm: int
    y_nm: int

class PcbSetArcTracksArcsItemEnd(TypedDict):
    x_nm: int
    y_nm: int

class PcbSetArcTracksArcsItemStart(TypedDict):
    x_nm: int
    y_nm: int

class PcbSetAssemblyProfileContent(TypedDict):
    bottom_side: NotRequired[Literal["viewed_from_bottom", "viewed_from_top"]]
    corrections: NotRequired[list[PcbSetAssemblyProfileContentCorrectionsItemWithCentroid | PcbSetAssemblyProfileContentCorrectionsItemWithRotation]]
    name: str
    provenance: PcbSetAssemblyProfileContentProvenanceAuthored | PcbSetAssemblyProfileContentProvenanceImported
    revision: int
    vendor: NotRequired[str]

class PcbSetAssemblyProfileContentCorrectionsItemCentroid(TypedDict):
    x_nm: int
    y_nm: int

class PcbSetAssemblyProfileContentCorrectionsItemWithCentroid(TypedDict):
    centroid: PcbSetAssemblyProfileContentCorrectionsItemCentroid
    definition: str
    library: str
    rotation: NotRequired[int]

class PcbSetAssemblyProfileContentCorrectionsItemWithRotation(TypedDict):
    centroid: NotRequired[PcbSetAssemblyProfileContentCorrectionsItemCentroid]
    definition: str
    library: str
    rotation: int

class PcbSetAssemblyProfileContentProvenanceAuthored(TypedDict):
    kind: Literal["authored"]

class PcbSetAssemblyProfileContentProvenanceImported(TypedDict):
    kind: Literal["imported"]
    source: str

class PcbSetBoardSetupSetup(TypedDict):
    layers: list[PcbSetBoardSetupSetupLayersItem]
    materials: NotRequired[list[PcbSetBoardSetupSetupMaterialsItem]]
    stackup: PcbSetBoardSetupSetupStackup

class PcbSetBoardSetupSetupLayersItem(TypedDict):
    id: str
    name: str
    purpose: Literal["adhesive", "copper", "courtyard", "fabrication", "mask", "mechanical", "outline", "paste", "silkscreen", "user"]
    side: NotRequired[Literal["back", "front"]]

class PcbSetBoardSetupSetupMaterialsItem(TypedDict):
    cte: NotRequired[list[PcbSetBoardSetupSetupMaterialsItemCteItem]]
    cti: NotRequired[list[PcbSetBoardSetupSetupMaterialsItemCtiItemWithCtiV | PcbSetBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup]]
    dielectric: NotRequired[list[PcbSetBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths | PcbSetBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths]]
    dielectric_strength: NotRequired[list[PcbSetBoardSetupSetupMaterialsItemDielectricStrengthItem]]
    family: NotRequired[str]
    id: str
    manufacturer: NotRequired[str]
    name: str
    product: NotRequired[str]
    revision: int
    source: NotRequired[PcbSetBoardSetupSetupMaterialsItemSource]
    tg: NotRequired[list[PcbSetBoardSetupSetupMaterialsItemTgItem]]
    thermal_conductivity: NotRequired[list[PcbSetBoardSetupSetupMaterialsItemThermalConductivityItem]]

class PcbSetBoardSetupSetupMaterialsItemCteItem(TypedDict):
    """Dependent required: `from_milli_c` requires `to_milli_c`; `to_milli_c` requires `from_milli_c`."""
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cte_ppb_per_k: int
    from_milli_c: NotRequired[int]
    method: NotRequired[str]
    region: NotRequired[Literal["above_tg", "below_tg"]]
    source: PcbSetBoardSetupSetupMaterialsItemCteItemSource
    to_milli_c: NotRequired[int]

class PcbSetBoardSetupSetupMaterialsItemCteItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbSetBoardSetupSetupMaterialsItemCtiItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbSetBoardSetupSetupMaterialsItemCtiItemWithCtiV(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cti_v: int
    material_group: NotRequired[Literal["I", "II", "IIIa", "IIIb"]]
    method: NotRequired[str]
    source: PcbSetBoardSetupSetupMaterialsItemCtiItemSource

class PcbSetBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    cti_v: NotRequired[int]
    material_group: Literal["I", "II", "IIIa", "IIIb"]
    method: NotRequired[str]
    source: PcbSetBoardSetupSetupMaterialsItemCtiItemSource

class PcbSetBoardSetupSetupMaterialsItemDielectricItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbSetBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    df_millionths: int
    dk_millionths: NotRequired[int]
    frequency_hz: NotRequired[int]
    glass_construction: NotRequired[str]
    method: NotRequired[str]
    resin_content_ppm: NotRequired[int]
    source: PcbSetBoardSetupSetupMaterialsItemDielectricItemSource
    specimen_thickness_nm: NotRequired[int]
    temperature_milli_c: NotRequired[int]
    value_kind: NotRequired[Literal["design", "test"]]

class PcbSetBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    df_millionths: NotRequired[int]
    dk_millionths: int
    frequency_hz: NotRequired[int]
    glass_construction: NotRequired[str]
    method: NotRequired[str]
    resin_content_ppm: NotRequired[int]
    source: PcbSetBoardSetupSetupMaterialsItemDielectricItemSource
    specimen_thickness_nm: NotRequired[int]
    temperature_milli_c: NotRequired[int]
    value_kind: NotRequired[Literal["design", "test"]]

class PcbSetBoardSetupSetupMaterialsItemDielectricStrengthItem(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    breakdown_v: int
    method: NotRequired[str]
    source: PcbSetBoardSetupSetupMaterialsItemDielectricStrengthItemSource
    specimen_thickness_nm: int

class PcbSetBoardSetupSetupMaterialsItemDielectricStrengthItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbSetBoardSetupSetupMaterialsItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbSetBoardSetupSetupMaterialsItemTgItem(TypedDict):
    basis: Literal["maximum", "measured", "minimum", "typical"]
    method: Literal["dma", "dsc", "tma"]
    source: PcbSetBoardSetupSetupMaterialsItemTgItemSource
    temperature_milli_c: int
    test_standard: NotRequired[str]

class PcbSetBoardSetupSetupMaterialsItemTgItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbSetBoardSetupSetupMaterialsItemThermalConductivityItem(TypedDict):
    axis: NotRequired[Literal["x", "y", "z"]]
    basis: Literal["maximum", "measured", "minimum", "typical"]
    conductivity_mw_per_m_k: int
    method: NotRequired[str]
    source: PcbSetBoardSetupSetupMaterialsItemThermalConductivityItemSource
    temperature_milli_c: NotRequired[int]

class PcbSetBoardSetupSetupMaterialsItemThermalConductivityItemSource(TypedDict):
    document: str
    locator: NotRequired[str]
    revision: NotRequired[str]

class PcbSetBoardSetupSetupStackup(TypedDict):
    declared_minimum_thickness_nm: NotRequired[int]
    finished_thickness_nm: NotRequired[int]
    finished_thickness_tolerance_nm: NotRequired[int]
    id: str
    layer_groups: NotRequired[list[PcbSetBoardSetupSetupStackupLayerGroupsItem]]
    strata: list[PcbSetBoardSetupSetupStackupStrataItemCopper | PcbSetBoardSetupSetupStackupStrataItemDielectric]

class PcbSetBoardSetupSetupStackupLayerGroupsItem(TypedDict):
    id: str
    layers: list[str]
    name: str

class PcbSetBoardSetupSetupStackupStrataItemCopper(TypedDict):
    base_copper: NotRequired[PcbSetBoardSetupSetupStackupStrataItemCopperBaseCopper]
    kind: Literal["copper"]
    layer: str
    role: NotRequired[Literal["mixed", "plane", "signal"]]
    thickness_basis: NotRequired[Literal["minimum", "nominal"]]
    thickness_nm: NotRequired[int]
    thickness_tolerance_nm: NotRequired[int]

class PcbSetBoardSetupSetupStackupStrataItemCopperBaseCopper(TypedDict):
    thickness_nm: NotRequired[int]
    weight_milli_oz: NotRequired[int]

class PcbSetBoardSetupSetupStackupStrataItemDielectric(TypedDict):
    construction: NotRequired[PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionCore | PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg]
    id: str
    kind: Literal["dielectric"]
    material: NotRequired[str]
    thickness_nm: NotRequired[int]
    thickness_tolerance_nm: NotRequired[int]

class PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionCore(TypedDict):
    glass_construction: NotRequired[str]
    kind: Literal["core"]
    material: NotRequired[PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial]

class PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial(TypedDict):
    id: str
    revision: int

class PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg(TypedDict):
    kind: Literal["prepreg"]
    plies: list[PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem]

class PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem(TypedDict):
    glass_style: NotRequired[str]
    id: str
    material: NotRequired[PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial]
    nominal_thickness_nm: NotRequired[int]
    resin_content_ppm: NotRequired[int]

class PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial(TypedDict):
    id: str
    revision: int

class PcbSetBoardSetupSilkscreen(TypedDict):
    pad_clearance_nm: int
    stroke_width_nm: int
    text_height_nm: int

class PcbSetDrawingPointsItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbSetDrawingText(TypedDict):
    content: str
    height_nm: int
    horizontal: Literal["end", "middle", "start"]
    mirrored: bool
    rotation_mdeg: int
    vertical: Literal["bottom", "middle", "top"]
    width_nm: int

class PcbSetFootprintReferenceOffsetOffset(TypedDict):
    x_nm: int
    y_nm: int

class PcbSetFootprintReferenceTextAppearance(TypedDict):
    align: NotRequired[Literal["end", "middle", "start"]]
    font: NotRequired[Literal["pcbcraft-stroke-1", "pcbcraft-technical-1"]]
    rotation: NotRequired[int]
    size: NotRequired[PcbSetFootprintReferenceTextAppearanceSize]
    text: NotRequired[str]
    visible: NotRequired[bool]

class PcbSetFootprintReferenceTextAppearanceSize(TypedDict):
    height_nm: int
    stroke_width_nm: int

class PcbSetFootprintReferenceTextOffset(TypedDict):
    x_nm: int
    y_nm: int

class PcbSetOutputRecipeContentAssemblyProfile(TypedDict):
    profile: str
    revision: int

class PcbSetOutputRecipeContentGerberLayers(TypedDict):
    assembly_layers: NotRequired[bool]
    assembly_profile: NotRequired[PcbSetOutputRecipeContentAssemblyProfile]
    board: str
    drill: bool
    file_stem: str
    gerber_layers: list[str]
    name: str
    origin: NotRequired[PcbSetOutputRecipeContentOriginBoardZero | PcbSetOutputRecipeContentOriginOutlineLowerLeft | PcbSetOutputRecipeContentOriginPoint]
    units: Literal["in", "mm"]

class PcbSetOutputRecipeContentOriginBoardZero(TypedDict):
    kind: Literal["board_zero"]

class PcbSetOutputRecipeContentOriginOutlineLowerLeft(TypedDict):
    kind: Literal["outline_lower_left"]

class PcbSetOutputRecipeContentOriginPoint(TypedDict):
    kind: Literal["point"]
    x_nm: int
    y_nm: int

class PcbSetOutputRecipeContentWithDrillTrue(TypedDict):
    assembly_layers: NotRequired[bool]
    assembly_profile: NotRequired[PcbSetOutputRecipeContentAssemblyProfile]
    board: str
    drill: Literal[True]
    file_stem: str
    gerber_layers: list[str]
    name: str
    origin: NotRequired[PcbSetOutputRecipeContentOriginBoardZero | PcbSetOutputRecipeContentOriginOutlineLowerLeft | PcbSetOutputRecipeContentOriginPoint]
    units: Literal["in", "mm"]

class PcbSetPlacementOriginOriginBoardZero(TypedDict):
    kind: Literal["board_zero"]

class PcbSetPlacementOriginOriginOutlineLowerLeft(TypedDict):
    kind: Literal["outline_lower_left"]

class PcbSetPlacementOriginOriginPoint(TypedDict):
    kind: Literal["point"]
    x_nm: int
    y_nm: int

class PcbSetRulesHoleSpacing(TypedDict):
    hole_to_copper_nm: NotRequired[int]
    hole_to_hole_nm: NotRequired[int]

class PcbSetRulesRules(TypedDict):
    clearance_nm: int
    edge_clearance_nm: int
    max_via_diameter_nm: int
    max_via_drill_nm: int
    min_annular_ring_nm: int
    min_track_width_nm: int
    min_via_diameter_nm: int
    min_via_drill_nm: int
    preferred_track_width_nm: int
    preferred_via_diameter_nm: int
    preferred_via_drill_nm: int

class PcbSetSilkscreenSettings(TypedDict):
    pad_clearance_nm: int
    stroke_width_nm: int
    text_height_nm: int

class PcbSetTestPointTargetPad(TypedDict):
    footprint: str
    kind: Literal["pad"]
    pad: str

class PcbSetTestPointTargetVia(TypedDict):
    kind: Literal["via"]
    via: str

class PcbSetViaNetTargetDerived(TypedDict):
    anchor: PcbSetViaNetTargetDerivedAnchor
    kind: Literal["derived"]

class PcbSetViaNetTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: PcbSetViaNetTargetDerivedAnchorScope
    terminal: str

class PcbSetViaNetTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbSetViaNetTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: PcbSetViaNetTargetPersistentScope

class PcbSetViaNetTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbSetZoneHolesItemItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbSetZoneOptions(TypedDict):
    clearance_nm: NotRequired[int]
    connection: Literal["none", "solid", "thermal"]
    min_island_area_nm2: int
    priority: int
    remove_unconnected_islands: NotRequired[bool]
    spoke_width_nm: int
    thermal_gap_nm: int

class PcbSetZonePointsItem(TypedDict):
    x_nm: int
    y_nm: int

class PcbSetZoneTargetDerived(TypedDict):
    anchor: PcbSetZoneTargetDerivedAnchor
    kind: Literal["derived"]

class PcbSetZoneTargetDerivedAnchor(TypedDict):
    kind: Literal["label", "port", "terminal"]
    object: int
    occurrence: str
    project: str
    scope: PcbSetZoneTargetDerivedAnchorScope
    terminal: str

class PcbSetZoneTargetDerivedAnchorScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbSetZoneTargetPersistent(TypedDict):
    kind: Literal["persistent"]
    net: str
    project: str
    scope: PcbSetZoneTargetPersistentScope

class PcbSetZoneTargetPersistentScope(TypedDict):
    id: str
    kind: Literal["board", "schematic"]

class PcbUnrouteConnectionFrom(TypedDict):
    footprint: str
    pad: str

class PcbUnrouteConnectionTo(TypedDict):
    footprint: str
    pad: str

class ProjectAdoptLifecyclePolicy(TypedDict):
    scheme: ProjectAdoptLifecyclePolicyScheme
    states: list[ProjectAdoptLifecyclePolicyStatesItem]

class ProjectAdoptLifecyclePolicyScheme(TypedDict):
    id: str
    library: str
    revision: int

class ProjectAdoptLifecyclePolicyStatesItem(TypedDict):
    disposition: Literal["deprecated", "draft", "obsolete", "released"]
    id: str
    label: str

class SchematicAttachJunctionToJunction(TypedDict):
    junction: str

class SchematicAttachJunctionToLabel(TypedDict):
    label: str

class SchematicAttachJunctionToNetLabel(TypedDict):
    net_label: str

class SchematicAttachJunctionToSheetPin(TypedDict):
    sheet_pin: str

class SchematicAttachJunctionToVariant1(TypedDict):
    symbol: str
    terminal: str

class SchematicAttachJunctionToVariant3(TypedDict):
    at: SchematicAttachJunctionToVariant3At
    wire: str

class SchematicAttachJunctionToVariant3At(TypedDict):
    x_nm: int
    y_nm: int

class SchematicBreakWireAt(TypedDict):
    x_nm: int
    y_nm: int

class SchematicCleanUpWiresItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[SchematicCleanUpWiresItemsNoConnectsItemJunction | SchematicCleanUpWiresItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class SchematicCleanUpWiresItemsNoConnectsItemJunction(TypedDict):
    junction: str

class SchematicCleanUpWiresItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class SchematicConnectPinsFrom(TypedDict):
    symbol: str
    terminal: str

class SchematicConnectPinsTo(TypedDict):
    symbol: str
    terminal: str

class SchematicCopyItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[SchematicCopyItemsNoConnectsItemJunction | SchematicCopyItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class SchematicCopyItemsNoConnectsItemJunction(TypedDict):
    junction: str

class SchematicCopyItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class SchematicCutItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[SchematicCutItemsNoConnectsItemJunction | SchematicCutItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class SchematicCutItemsNoConnectsItemJunction(TypedDict):
    junction: str

class SchematicCutItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class SchematicDeleteItemsItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[SchematicDeleteItemsItemsNoConnectsItemJunction | SchematicDeleteItemsItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class SchematicDeleteItemsItemsNoConnectsItemJunction(TypedDict):
    junction: str

class SchematicDeleteItemsItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class SchematicDeleteWireSegmentAt(TypedDict):
    x_nm: int
    y_nm: int

class SchematicDrawWireBendsItem(TypedDict):
    x_nm: int
    y_nm: int

class SchematicDrawWireFromJunction(TypedDict):
    junction: str

class SchematicDrawWireFromLabel(TypedDict):
    label: str

class SchematicDrawWireFromNetLabel(TypedDict):
    net_label: str

class SchematicDrawWireFromSheetPin(TypedDict):
    sheet_pin: str

class SchematicDrawWireFromVariant1(TypedDict):
    symbol: str
    terminal: str

class SchematicDrawWireFromVariant3(TypedDict):
    x_nm: int
    y_nm: int

class SchematicDrawWireFromVariant4(TypedDict):
    at: SchematicDrawWireFromVariant4At
    wire: str

class SchematicDrawWireFromVariant4At(TypedDict):
    x_nm: int
    y_nm: int

class SchematicDrawWireToJunction(TypedDict):
    junction: str

class SchematicDrawWireToLabel(TypedDict):
    label: str

class SchematicDrawWireToNetLabel(TypedDict):
    net_label: str

class SchematicDrawWireToSheetPin(TypedDict):
    sheet_pin: str

class SchematicDrawWireToVariant1(TypedDict):
    symbol: str
    terminal: str

class SchematicDrawWireToVariant3(TypedDict):
    x_nm: int
    y_nm: int

class SchematicDrawWireToVariant4(TypedDict):
    at: SchematicDrawWireToVariant4At
    wire: str

class SchematicDrawWireToVariant4At(TypedDict):
    x_nm: int
    y_nm: int

class SchematicHealWiresItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[SchematicHealWiresItemsNoConnectsItemJunction | SchematicHealWiresItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class SchematicHealWiresItemsNoConnectsItemJunction(TypedDict):
    junction: str

class SchematicHealWiresItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class SchematicJoinWiresAt(TypedDict):
    x_nm: int
    y_nm: int

class SchematicMirrorItemsItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[SchematicMirrorItemsItemsNoConnectsItemJunction | SchematicMirrorItemsItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class SchematicMirrorItemsItemsNoConnectsItemJunction(TypedDict):
    junction: str

class SchematicMirrorItemsItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class SchematicMoveItemsItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[SchematicMoveItemsItemsNoConnectsItemJunction | SchematicMoveItemsItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class SchematicMoveItemsItemsNoConnectsItemJunction(TypedDict):
    junction: str

class SchematicMoveItemsItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class SchematicMoveJunctionTo(TypedDict):
    x_nm: int
    y_nm: int

class SchematicMoveWireCornerAt(TypedDict):
    x_nm: int
    y_nm: int

class SchematicMoveWireCornerTo(TypedDict):
    x_nm: int
    y_nm: int

class SchematicMoveWireSegmentAt(TypedDict):
    x_nm: int
    y_nm: int

class SchematicMoveWireSegmentTo(TypedDict):
    x_nm: int
    y_nm: int

class SchematicPlaceNetLabelText(TypedDict):
    align: Literal["end", "middle", "start"]
    height_nm: int
    offset: SchematicPlaceNetLabelTextOffset | None
    rotation: Literal[0, 90, 180, 270]
    show_name: bool
    visible: bool

class SchematicPlaceNetLabelTextOffset(TypedDict):
    x_nm: int
    y_nm: int

class SchematicPlacePartManufacturer(TypedDict):
    id: str
    library: str
    revision: int

class SchematicPlacePartRequirementsValueOneOf(TypedDict):
    operator: Literal["one_of"]
    values: list[SchematicPlacePartRequirementsValueOneOfValuesItem]

class SchematicPlacePartRequirementsValueOneOfValuesItem(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class SchematicPlacePartRequirementsValueRange(TypedDict):
    maximum: SchematicPlacePartRequirementsValueRangeMaximum
    minimum: SchematicPlacePartRequirementsValueRangeMinimum
    operator: Literal["range"]

class SchematicPlacePartRequirementsValueRangeMaximum(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class SchematicPlacePartRequirementsValueRangeMinimum(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class SchematicPlacePartRequirementsValueVariant1(TypedDict):
    operator: Literal["at_least", "at_most", "exact"]
    value: SchematicPlacePartRequirementsValueVariant1Value

class SchematicPlacePartRequirementsValueVariant1Value(TypedDict):
    type: Literal["boolean", "choice", "integer", "quantity", "text"]
    unit: NotRequired[str]
    value: Any

class SchematicPreviewSplitSheetItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[SchematicPreviewSplitSheetItemsNoConnectsItemJunction | SchematicPreviewSplitSheetItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class SchematicPreviewSplitSheetItemsNoConnectsItemJunction(TypedDict):
    junction: str

class SchematicPreviewSplitSheetItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class SchematicPreviewWireCleanupItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[SchematicPreviewWireCleanupItemsNoConnectsItemJunction | SchematicPreviewWireCleanupItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class SchematicPreviewWireCleanupItemsNoConnectsItemJunction(TypedDict):
    junction: str

class SchematicPreviewWireCleanupItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class SchematicSetNetLabelText(TypedDict):
    align: Literal["end", "middle", "start"]
    height_nm: int
    offset: SchematicSetNetLabelTextOffset | None
    rotation: Literal[0, 90, 180, 270]
    show_name: bool
    visible: bool

class SchematicSetNetLabelTextOffset(TypedDict):
    x_nm: int
    y_nm: int

class SchematicSetNoConnectTargetJunction(TypedDict):
    junction: str

class SchematicSetNoConnectTargetVariant1(TypedDict):
    part: str
    terminal: str

class SchematicSetSymbolFieldsFieldLayoutValue(TypedDict):
    align: Literal["end", "middle", "start"]
    height_nm: int
    offset: SchematicSetSymbolFieldsFieldLayoutValueOffset | None
    rotation: Literal[0, 90, 180, 270]
    show_name: bool
    visible: bool

class SchematicSetSymbolFieldsFieldLayoutValueOffset(TypedDict):
    x_nm: int
    y_nm: int

class SchematicSetSymbolFieldsMetadata(TypedDict):
    attributes: SchematicSetSymbolFieldsMetadataAttributes
    fields: dict[str, SchematicSetSymbolFieldsMetadataFieldsValue]

class SchematicSetSymbolFieldsMetadataAttributes(TypedDict):
    do_not_populate: bool
    exclude_from_board: bool
    exclude_from_bom: bool
    exclude_from_position_files: bool
    exclude_from_simulation: bool

class SchematicSetSymbolFieldsMetadataFieldsValue(TypedDict):
    name: str
    value: str

class SchematicSliceWireAt(TypedDict):
    x_nm: int
    y_nm: int

class SchematicSplitSheetItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[SchematicSplitSheetItemsNoConnectsItemJunction | SchematicSplitSheetItemsNoConnectsItemVariant1]]
    symbols: list[str]
    texts: NotRequired[list[str]]
    wires: list[str]

class SchematicSplitSheetItemsNoConnectsItemJunction(TypedDict):
    junction: str

class SchematicSplitSheetItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class SheetSetPageAt(TypedDict):
    x_nm: int
    y_nm: int

class SheetSetTemplateTemplate(TypedDict):
    library: str
    name: str
    revision: int

class UiClickModifiers(TypedDict):
    alt: NotRequired[bool]
    command: NotRequired[bool]
    ctrl: NotRequired[bool]
    shift: NotRequired[bool]

class UiClickTargetHandle(TypedDict):
    handle: str

class UiClickTargetVariant2(TypedDict):
    x: int | float
    y: int | float

class UiDragFromHandle(TypedDict):
    handle: str

class UiDragFromVariant2(TypedDict):
    x: int | float
    y: int | float

class UiDragModifiers(TypedDict):
    alt: NotRequired[bool]
    command: NotRequired[bool]
    ctrl: NotRequired[bool]
    shift: NotRequired[bool]

class UiDragToHandle(TypedDict):
    handle: str

class UiDragToVariant2(TypedDict):
    x: int | float
    y: int | float

class UiKeyModifiers(TypedDict):
    alt: NotRequired[bool]
    command: NotRequired[bool]
    ctrl: NotRequired[bool]
    shift: NotRequired[bool]

class UiMoveTargetHandle(TypedDict):
    handle: str

class UiMoveTargetVariant2(TypedDict):
    x: int | float
    y: int | float

class UiProjectAt(TypedDict):
    x_nm: int
    y_nm: int

class UiScrollModifiers(TypedDict):
    alt: NotRequired[bool]
    command: NotRequired[bool]
    ctrl: NotRequired[bool]
    shift: NotRequired[bool]

class UiScrollTargetHandle(TypedDict):
    handle: str

class UiScrollTargetVariant2(TypedDict):
    x: int | float
    y: int | float

class ViewCenterAt(TypedDict):
    x_nm: int
    y_nm: int

class ViewHighlightNetTargetClear(TypedDict):
    kind: Literal["clear"]

class ViewHighlightNetTargetCopper(TypedDict):
    id: str
    kind: Literal["copper"]

class ViewHighlightNetTargetNet(TypedDict):
    index: int
    kind: Literal["net"]

class ViewHighlightNetTargetPad(TypedDict):
    footprint: str
    kind: Literal["pad"]
    pad: str

class ViewHighlightNetTargetWire(TypedDict):
    kind: Literal["wire"]
    wire: str

class ViewSelectInspectionTargetsItemPad(TypedDict):
    board: str
    footprint: str
    kind: Literal["pad"]
    pad: str
    project: str

class ViewSelectInspectionTargetsItemTerminal(TypedDict):
    kind: Literal["terminal"]
    project: str
    sheet: str
    symbol: str
    terminal: str

class ViewSelectItems(TypedDict):
    net_labels: NotRequired[list[str]]
    no_connects: NotRequired[list[ViewSelectItemsNoConnectsItemJunction | ViewSelectItemsNoConnectsItemVariant1]]
    symbols: list[str]
    wires: list[str]

class ViewSelectItemsNoConnectsItemJunction(TypedDict):
    junction: str

class ViewSelectItemsNoConnectsItemVariant1(TypedDict):
    part: str
    terminal: str

class _AnnotateNamespace:
    """Project commands in the `annotate` namespace."""
    def apply(
        self,
        *,
        token: str,
    ) -> CommandResult: ...
    def preview(
        self,
        *,
        expected_revision: int = ...,
        sheet: str = ...,
    ) -> CommandResult: ...

class _AppNamespace:
    """Live-editor window commands in the `app` namespace (scope: `window`)."""
    def board_image(
        self,
        *,
        action: Literal["cancel", "preview", "render"],
        view: int,
    ) -> CommandResult: ...
    def library_browse(
        self,
        *,
        view: int,
        browser_width: int = ...,
        definition_revision: int = ...,
        fit: bool = ...,
        item: str = ...,
        library: str = ...,
        pan_x: int = ...,
        pan_y: int = ...,
        preview: Literal["footprint", "symbol"] = ...,
        preview_width: int = ...,
        query: str = ...,
        scope: Literal["project", "sources"] = ...,
        source: str = ...,
        tree_action: Literal["collapse_all", "expand_all"] = ...,
        type: int = ...,
        zoom_percent: int = ...,
    ) -> CommandResult: ...
    def library_catalog_edit(
        self,
        *,
        view: int,
        copy: bool = ...,
    ) -> CommandResult: ...
    def library_close(
        self,
        *,
        document: int,
        discard: bool = ...,
    ) -> CommandResult: ...
    def library_copy(
        self,
        *,
        document: int,
    ) -> CommandResult: ...
    def library_delete_footprint(
        self,
        *,
        view: int,
        phase: Literal["cancel", "confirm", "prepare"] = ...,
        token: str = ...,
    ) -> CommandResult: ...
    def library_delete_part(
        self,
        *,
        view: int,
        phase: Literal["cancel", "confirm", "prepare"] = ...,
        token: str = ...,
    ) -> CommandResult: ...
    def library_delete_symbol(
        self,
        *,
        view: int,
        phase: Literal["cancel", "confirm", "prepare"] = ...,
        token: str = ...,
    ) -> CommandResult: ...
    def library_edit(
        self,
        *,
        action: AppLibraryEditAction,
        document: int,
        expected_revision: int,
        dry_run: bool = ...,
    ) -> CommandResult: ...
    def library_focus(
        self,
        *,
        document: int = ...,
    ) -> CommandResult: ...
    def library_fork_selected(
        self,
        *,
        kind: Literal["footprint", "symbol"],
        view: int,
    ) -> CommandResult: ...
    def library_new(
        self,
        *,
        kind: Literal["footprint", "symbol"],
    ) -> CommandResult: ...
    def library_open(self) -> CommandResult: ...
    @overload
    def library_pin_remap(
        self,
        *,
        document: str,
        expected_revision: str,
        phase: Literal["preview"],
        pins: list[AppLibraryPinRemapPinsItem],
    ) -> CommandResult: ...
    @overload
    def library_pin_remap(
        self,
        *,
        document: str,
        expected_revision: str,
        phase: Literal["apply", "cancel"],
        token: str,
    ) -> CommandResult: ...
    def library_publish(
        self,
        *,
        document: int,
        expected_revision: int,
        source: str,
        allow_older: bool = ...,
        copy: bool = ...,
    ) -> CommandResult: ...
    def library_save(
        self,
        *,
        document: int,
        export: bool = ...,
    ) -> CommandResult: ...
    def library_source(
        self,
        *,
        action: Literal["add", "delete", "export", "new", "refresh", "relocate", "remove"],
        view: int,
        source: str = ...,
    ) -> CommandResult: ...
    def library_view(
        self,
        *,
        document: int,
        browser: bool = ...,
        center: AppLibraryViewCenter = ...,
        definition: bool = ...,
        fit: bool = ...,
        grid_spacing_nm: int = ...,
        properties: bool = ...,
        ribbon_tab: Literal["draw", "library", "view"] = ...,
        selected: int = ...,
        selected_objects: list[int] = ...,
        view: int = ...,
        zoom_percent: int = ...,
    ) -> CommandResult: ...
    def open_fabrication_package(
        self,
        *,
        path: str,
        view: int,
    ) -> CommandResult: ...
    def part_edit(
        self,
        *,
        document: int,
        expected_revision: int,
        record: dict[str, Any],
    ) -> CommandResult: ...
    def part_focus(
        self,
        *,
        document: int,
    ) -> CommandResult: ...
    def part_history(
        self,
        *,
        document: int,
        expected_revision: int,
        redo: bool = ...,
    ) -> CommandResult: ...
    def part_new(
        self,
        *,
        symbol: AppPartNewSymbol = ...,
    ) -> CommandResult: ...
    def part_orderable(
        self,
        *,
        part: AppPartOrderablePart,
    ) -> CommandResult: ...
    def part_reference(
        self,
        *,
        document: int,
        expected_revision: int,
        field: AppPartReferenceFieldField | AppPartReferenceFieldVariant2,
        reference: AppPartReferenceReference = ...,
    ) -> CommandResult: ...
    def set_fabrication_layer(
        self,
        *,
        filename: str,
        view: int,
        visible: bool,
    ) -> CommandResult: ...
    def set_home(
        self,
        *,
        shown: bool,
    ) -> CommandResult: ...
    def set_preferences(
        self,
        *,
        autosave_minutes: Literal[0, 1, 5, 10] = ...,
        board_grid_style: Literal["dots", "lines", "off"] = ...,
        board_grid_visible: bool = ...,
        builtin_basic_components: bool = ...,
        builtin_power: bool = ...,
        grid_opacity_percent: int = ...,
        middle_drag_zoom: bool = ...,
        panel_placement: Literal["focused_pane", "window_edges"] = ...,
        panel_style: Literal["compact", "floating"] = ...,
        placement_filter: AppSetPreferencesPlacementFilter = ...,
        reverse_zoom: bool = ...,
        right_drag_pan: bool = ...,
        save_to_project_minutes: Literal[0, 1, 5, 10] = ...,
        scale_percent: int = ...,
        schematic_canvas_color_dark: str | None = ...,
        schematic_canvas_color_light: str | None = ...,
        schematic_grid_outside_paper: bool = ...,
        schematic_grid_visible: bool = ...,
        schematic_paper_background: Literal["custom", "shaded", "uniform"] = ...,
        schematic_paper_color_dark: str | None = ...,
        schematic_paper_color_light: str | None = ...,
        scroll: Literal["pan", "zoom"] = ...,
        selection_follow: Literal["both", "off", "primary_follows_secondary", "secondary_follows_primary"] = ...,
        theme: Literal["dark", "light", "system"] = ...,
        units: Literal["mil", "mm"] = ...,
        zoom_around: Literal["center", "pointer"] = ...,
        zoom_speed_percent: int = ...,
    ) -> CommandResult: ...
    def set_render_board(
        self,
        *,
        board: str,
        view: int,
    ) -> CommandResult: ...
    def set_workspace(
        self,
        *,
        workspace: Literal["board", "footprint_editor", "library", "manufacturing", "render", "schematic", "symbol_editor"],
        placement: Literal["beside", "here", "window"] = ...,
        view: int = ...,
    ) -> CommandResult: ...
    def update_pcb(
        self,
        *,
        view: int,
    ) -> CommandResult: ...

class _ArrangementNamespace:
    """Live-editor window commands in the `arrangement` namespace (scope: `window`)."""
    def create(
        self,
        *,
        name: str,
        copy_of: int = ...,
        single_view: bool = ...,
    ) -> CommandResult: ...
    def delete(
        self,
        *,
        arrangement: int,
    ) -> CommandResult: ...
    def rename(
        self,
        *,
        arrangement: int,
        name: str,
    ) -> CommandResult: ...
    def select(
        self,
        *,
        arrangement: int,
    ) -> CommandResult: ...

class _EditNamespace:
    """Project commands in the `edit` namespace."""
    def redo(self) -> CommandResult: ...
    def undo(self) -> CommandResult: ...

class _ElectricalIntentNamespace:
    """Project commands in the `electrical_intent` namespace."""
    def inspect(
        self,
        *,
        target: ElectricalIntentInspectTargetNet | ElectricalIntentInspectTargetNetClass,
        version: Literal[1],
    ) -> CommandResult: ...
    def set(
        self,
        *,
        expected_revision: int,
        intent: ElectricalIntentSetIntent,
        target: ElectricalIntentSetTargetNet | ElectricalIntentSetTargetNetClass,
        version: Literal[1],
        dry_run: bool = ...,
    ) -> CommandResult: ...

class _FileNamespace:
    """Live-editor window commands in the `file` namespace (scope: `window`)."""
    def abandon(
        self,
        *,
        operation: int,
    ) -> CommandResult: ...
    def archive_folder(
        self,
        *,
        path: str,
        trash_source: bool = ...,
    ) -> CommandResult: ...
    def close(self) -> CommandResult: ...
    def import_kicad(
        self,
        *,
        path: str,
        board: str = ...,
    ) -> CommandResult: ...
    def open(
        self,
        *,
        path: str,
    ) -> CommandResult: ...
    def open_example(
        self,
        *,
        example: Literal["dual-led", "sensor-node"],
    ) -> CommandResult: ...
    def save(self) -> CommandResult: ...
    def save_as(
        self,
        *,
        format: Literal["archive", "folder"],
        path: str,
    ) -> CommandResult: ...

class _LibraryNamespace:
    """Project commands in the `library` namespace."""
    def apply_adoption(
        self,
        *,
        expected_revision: int,
        instances: list[str],
        preview: str,
    ) -> CommandResult: ...
    def available_revisions(self) -> CommandResult: ...
    def check(
        self,
        *,
        documents: dict[str, str],
        item: dict[str, Any] = ...,
        record: dict[str, Any] = ...,
        severity: LibraryCheckSeverity = ...,
        stage: Literal["edit", "place", "publish"] = ...,
    ) -> CommandResult: ...
    def lifecycle_assertion(
        self,
        *,
        assertion: str,
        assertion_revision: int,
        library: str,
    ) -> CommandResult: ...
    def list_sources(self) -> CommandResult: ...
    def load_source(
        self,
        *,
        documents: dict[str, str],
        source: str,
    ) -> CommandResult: ...
    def parse_quantity(
        self,
        *,
        quantity: Literal["capacitance", "current", "frequency", "inductance", "length", "power", "ratio", "resistance", "temperature", "time", "voltage"],
        value: str,
    ) -> CommandResult: ...
    def prepare_part_publication(
        self,
        *,
        documents: dict[str, str],
        record: dict[str, Any],
        allow_older: bool = ...,
        base_revision: int = ...,
        copy: bool = ...,
    ) -> CommandResult: ...
    def prepare_publication(
        self,
        *,
        documents: dict[str, str],
        item: dict[str, Any],
        allow_older: bool = ...,
        base_revision: int = ...,
        copy: bool = ...,
    ) -> CommandResult: ...
    def preview_adoption(
        self,
        *,
        expected_revision: int,
        instances: list[str],
    ) -> CommandResult: ...
    def preview_footprint_revision(
        self,
        *,
        board: str,
        part_instance: str,
        pad: str = ...,
    ) -> CommandResult: ...
    def preview_pin_remap(
        self,
        *,
        item: dict[str, Any],
        pins: list[LibraryPreviewPinRemapPinsItem],
        base_revision: str = ...,
    ) -> CommandResult: ...
    def preview_pin_table(
        self,
        *,
        text: str,
        delimiter: Literal["auto", "comma", "semicolon", "tab"] = ...,
        has_header: bool = ...,
        mapping: LibraryPreviewPinTableMapping = ...,
    ) -> CommandResult: ...
    def read_symbol(
        self,
        *,
        definition: str = ...,
        definition_revision: int = ...,
        library: str = ...,
        symbol: str = ...,
    ) -> CommandResult: ...
    def remove_source(
        self,
        *,
        source: str,
    ) -> CommandResult: ...
    def resolve_part(
        self,
        *,
        definition: str,
        definition_revision: int,
        library: str,
    ) -> CommandResult: ...
    def search(
        self,
        *,
        include_older: bool = ...,
        kind: Literal["category", "footprint", "manufacturer_part", "model", "part", "symbol"] = ...,
        query: str = ...,
    ) -> CommandResult: ...
    def where_used(
        self,
        *,
        definition: str,
        definition_revision: int,
        kind: Literal["category", "footprint", "manufacturer_part", "model", "part", "symbol"],
        library: str,
    ) -> CommandResult: ...

class _NetClassesNamespace:
    """Project commands in the `net_classes` namespace."""
    def create(
        self,
        *,
        expected_revision: int,
        name: str,
        rules: NetClassesCreateRules,
    ) -> CommandResult: ...
    def inspect(self) -> CommandResult: ...
    def remove(
        self,
        *,
        class_: str,
        expected_revision: int,
        rebind: str = ...,
    ) -> CommandResult:
        """Wire parameters: `class_` -> `"class"`."""
        ...
    def resolve(
        self,
        *,
        classes: list[str],
        board: str = ...,
        other_classes: list[str] = ...,
    ) -> CommandResult: ...
    def update(
        self,
        *,
        class_: str,
        expected_revision: int,
        name: str,
        rules: NetClassesUpdateRules,
    ) -> CommandResult:
        """Wire parameters: `class_` -> `"class"`."""
        ...

class _NetsNamespace:
    """Project commands in the `nets` namespace."""
    def create_pair(
        self,
        *,
        expected_revision: int,
        name: str,
        negative: str,
        pair: str,
        positive: str,
        dry_run: bool = ...,
    ) -> CommandResult: ...
    def inspect_appearance(
        self,
        *,
        target: NetsInspectAppearanceTargetDerived | NetsInspectAppearanceTargetPersistent,
    ) -> CommandResult: ...
    def inspect_classes(
        self,
        *,
        target: NetsInspectClassesTargetDerived | NetsInspectClassesTargetPersistent = ...,
    ) -> CommandResult: ...
    def promote(
        self,
        *,
        anchor: NetsPromoteAnchorLabel | NetsPromoteAnchorNetLabel | NetsPromoteAnchorSheetPin | NetsPromoteAnchorVariant1 | NetsPromoteAnchorVariant5,
        expected_revision: int,
        board: str = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def remove_pair(
        self,
        *,
        expected_revision: int,
        pair: str,
        dry_run: bool = ...,
    ) -> CommandResult: ...
    def resolve_ambiguity(
        self,
        *,
        anchor: NetsResolveAmbiguityAnchorLabel | NetsResolveAmbiguityAnchorNetLabel | NetsResolveAmbiguityAnchorSheetPin | NetsResolveAmbiguityAnchorVariant1 | NetsResolveAmbiguityAnchorVariant5,
        expected_revision: int,
        net: str,
        board: str = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def set_appearance(
        self,
        *,
        appearance: NetsSetAppearanceAppearance | None,
        expected_revision: int,
        target: NetsSetAppearanceTargetDerived | NetsSetAppearanceTargetPersistent,
    ) -> CommandResult: ...
    def set_classes(
        self,
        *,
        classes: list[str],
        expected_revision: int,
        target: NetsSetClassesTargetDerived | NetsSetClassesTargetPersistent,
    ) -> CommandResult: ...
    def set_properties(
        self,
        *,
        changes: NetsSetPropertiesChanges,
        expected_revision: int,
        targets: list[NetsSetPropertiesTargetsItemDerived | NetsSetPropertiesTargetsItemPersistent],
    ) -> CommandResult: ...
    def sheet_overview(
        self,
        *,
        sheet: str = ...,
    ) -> CommandResult: ...
    def update_pair(
        self,
        *,
        expected_revision: int,
        name: str,
        negative: str,
        pair: str,
        positive: str,
        dry_run: bool = ...,
        reviewed: bool = ...,
    ) -> CommandResult: ...

class _ParameterNamespace:
    """Project commands in the `parameter` namespace."""
    def list(
        self,
        *,
        scope: Literal["project", "sheet"],
        sheet: str = ...,
    ) -> CommandResult: ...
    def resolve(
        self,
        *,
        text: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def set(
        self,
        *,
        expected_revision: int,
        name: str,
        scope: Literal["project", "sheet"],
        rename: str = ...,
        sheet: str = ...,
        value: str | None = ...,
    ) -> CommandResult: ...

class _PartNamespace:
    """Project commands in the `part` namespace."""
    def inspect_fields(self) -> CommandResult: ...
    def set_fields(
        self,
        *,
        edits: list[PartSetFieldsEditsItem],
        expected_revision: int,
        dry_run: bool = ...,
    ) -> CommandResult: ...
    def set_selection(
        self,
        *,
        component: str,
        expected_revision: int,
        manufacturer: PartSetSelectionManufacturer | None = ...,
        manufacturer_digest: str = ...,
        package: str | None = ...,
        requirements: dict[str, PartSetSelectionRequirementsValueOneOf | PartSetSelectionRequirementsValueRange | PartSetSelectionRequirementsValueVariant1] = ...,
    ) -> CommandResult: ...

class _PartGroupsNamespace:
    """Project commands in the `part_groups` namespace."""
    def create(
        self,
        *,
        expected_revision: int,
        name: str,
    ) -> CommandResult: ...
    def inspect(self) -> CommandResult: ...
    def remove(
        self,
        *,
        expected_revision: int,
        group: str,
    ) -> CommandResult: ...
    def update(
        self,
        *,
        expected_revision: int,
        group: str,
        name: str,
    ) -> CommandResult: ...

class _PartInstancesNamespace:
    """Project commands in the `part_instances` namespace."""
    def inspect_groups(
        self,
        *,
        part_instance: str = ...,
    ) -> CommandResult: ...
    def set_groups(
        self,
        *,
        expected_revision: int,
        groups: list[str],
        part_instance: str,
    ) -> CommandResult: ...
    def set_pin_function(
        self,
        *,
        expected_revision: int,
        function: str | None,
        target: PartInstancesSetPinFunctionTarget,
        dry_run: bool = ...,
    ) -> CommandResult: ...

class _PcbNamespace:
    """Project commands in the `pcb` namespace."""
    def add_drawing(
        self,
        *,
        closed: bool,
        expected_revision: int,
        layer: str,
        points: list[PcbAddDrawingPointsItem],
        board: str = ...,
        filled: bool = ...,
        stroke_nm: int = ...,
        text: PcbAddDrawingText = ...,
    ) -> CommandResult: ...
    def add_relation(
        self,
        *,
        expected_revision: int,
        relation: PcbAddRelationRelation,
        board: str = ...,
    ) -> CommandResult: ...
    def add_tracks(
        self,
        *,
        expected_revision: int,
        layer: str,
        points: list[PcbAddTracksPointsItem],
        board: str = ...,
        layer_changes: list[PcbAddTracksLayerChangesItem] = ...,
        merge_same_net: bool = ...,
        replacements: list[PcbAddTracksReplacementsItem] = ...,
        via_diameter_nm: int = ...,
        via_drill_nm: int = ...,
        via_moves: list[PcbAddTracksViaMovesItem] = ...,
        width_nm: int = ...,
    ) -> CommandResult: ...
    def add_via(
        self,
        *,
        at: PcbAddViaAt,
        expected_revision: int,
        board: str = ...,
        target: PcbAddViaTargetDerived | PcbAddViaTargetPersistent = ...,
        via_diameter_nm: int = ...,
        via_drill_nm: int = ...,
    ) -> CommandResult: ...
    def add_zone(
        self,
        *,
        expected_revision: int,
        layer: str,
        points: list[PcbAddZonePointsItem],
        board: str = ...,
        holes: list[list[PcbAddZoneHolesItemItem]] = ...,
        net: str = ...,
        options: PcbAddZoneOptions = ...,
        target: PcbAddZoneTargetDerived | PcbAddZoneTargetPersistent = ...,
    ) -> CommandResult: ...
    def adopt_assembly_profile(
        self,
        *,
        acceptance: str,
        board: str,
        expected_revision: int,
        profile: str,
        revision: int | None,
    ) -> CommandResult: ...
    def align_footprints(
        self,
        *,
        expected_revision: int,
        footprints: list[str],
        mode: Literal["bottom", "center_x", "center_y", "distribute_x", "distribute_y", "left", "right", "top"],
        board: str = ...,
        dry_run: bool = ...,
        pitch_nm: int = ...,
        reference_footprint: str = ...,
    ) -> CommandResult: ...
    def analyze_track_capacity(
        self,
        *,
        current: PcbAnalyzeTrackCapacityCurrent,
        target: PcbAnalyzeTrackCapacityTargetDerived | PcbAnalyzeTrackCapacityTargetPersistent,
        temperature_rise: PcbAnalyzeTrackCapacityTemperatureRise,
        board: str = ...,
    ) -> CommandResult: ...
    def analyze_voltage_drop(
        self,
        *,
        loads: list[PcbAnalyzeVoltageDropLoadsItem],
        source: PcbAnalyzeVoltageDropSource,
        target: PcbAnalyzeVoltageDropTargetDerived | PcbAnalyzeVoltageDropTargetPersistent,
        temperature_rise: PcbAnalyzeVoltageDropTemperatureRise,
        board: str = ...,
        max_drop: PcbAnalyzeVoltageDropMaxDrop = ...,
    ) -> CommandResult: ...
    def apply_footprint_revision(
        self,
        *,
        acceptance: str,
        board: str,
        expected_revision: int,
        mapping: dict[str, list[str] | str],
        part_instance: str,
        unconnected_pads: list[str] = ...,
    ) -> CommandResult: ...
    def apply_relation_preview(
        self,
        *,
        accept_loss: list[str],
        confirm_remaps: list[str],
        expected_revision: int,
        token: str,
    ) -> CommandResult: ...
    def apply_update(
        self,
        *,
        expected_revision: int,
        plan_token: str,
        accept_loss: list[str] = ...,
        board: str = ...,
        confirm_remaps: list[str] = ...,
    ) -> CommandResult: ...
    def assign_footprint(
        self,
        *,
        component: str,
        definition: str,
        definition_revision: int,
        expected_revision: int,
        library: str,
        mapping: dict[str, list[str] | str],
        board: str = ...,
        unconnected_pads: list[str] = ...,
    ) -> CommandResult: ...
    def cancel_board_setup_preview(
        self,
        *,
        plan_token: str,
        board: str = ...,
    ) -> CommandResult: ...
    def cancel_relation_preview(
        self,
        *,
        token: str,
    ) -> CommandResult: ...
    def cancel_update(
        self,
        *,
        plan_token: str,
    ) -> CommandResult: ...
    def check_assembly(
        self,
        *,
        board: str = ...,
    ) -> CommandResult: ...
    def check_design(
        self,
        *,
        board: str = ...,
        clearance_nm: int = ...,
        edge_clearance_nm: int = ...,
        hole_to_copper_nm: int = ...,
        hole_to_hole_nm: int = ...,
        max_via_diameter_nm: int = ...,
        max_via_drill_nm: int = ...,
        min_annular_ring_nm: int = ...,
        min_track_width_nm: int = ...,
        min_via_diameter_nm: int = ...,
        min_via_drill_nm: int = ...,
    ) -> CommandResult: ...
    def copy(
        self,
        *,
        expected_revision: int,
        items: PcbCopyItems,
        board: str = ...,
    ) -> CommandResult: ...
    def create_board(
        self,
        *,
        expected_revision: int,
        name: str = ...,
        setup: PcbCreateBoardSetup = ...,
        silkscreen: PcbCreateBoardSilkscreen = ...,
    ) -> CommandResult: ...
    def cut(
        self,
        *,
        expected_revision: int,
        items: PcbCutItems,
        board: str = ...,
    ) -> CommandResult: ...
    def delete_drawing(
        self,
        *,
        drawing: str,
        expected_revision: int,
        board: str = ...,
    ) -> CommandResult: ...
    def delete_footprints(
        self,
        *,
        expected_revision: int,
        footprints: list[str],
        board: str = ...,
    ) -> CommandResult: ...
    def delete_items(
        self,
        *,
        expected_revision: int,
        items: PcbDeleteItemsItems,
        board: str = ...,
    ) -> CommandResult: ...
    def delete_relations(
        self,
        *,
        expected_revision: int,
        ids: list[str],
        board: str = ...,
    ) -> CommandResult: ...
    def delete_tracks(
        self,
        *,
        expected_revision: int,
        board: str = ...,
        tracks: list[str] = ...,
        vias: list[str] = ...,
    ) -> CommandResult: ...
    def delete_zones(
        self,
        *,
        expected_revision: int,
        zones: list[str],
        board: str = ...,
    ) -> CommandResult: ...
    def edit_relation(
        self,
        *,
        edit: PcbEditRelationEdit,
        expected_revision: int,
        id: str,
        board: str = ...,
    ) -> CommandResult: ...
    def edit_teardrops(
        self,
        *,
        board: str,
        edits: PcbEditTeardropsEdits,
        expected_revision: int,
        dry_run: bool = ...,
    ) -> CommandResult: ...
    def export_assembly(
        self,
        *,
        board: str = ...,
        variant: str | None = ...,
    ) -> CommandResult: ...
    def export_fabrication(
        self,
        *,
        board: str = ...,
        configuration: PcbExportFabricationConfigurationGerberLayers | PcbExportFabricationConfigurationWithDrillTrue | None = ...,
    ) -> CommandResult: ...
    def export_netlist(
        self,
        *,
        board: str = ...,
        dry_run: bool = ...,
    ) -> CommandResult: ...
    def feature_catalog(
        self,
        *,
        board: str = ...,
        fp: str = ...,
    ) -> CommandResult: ...
    def initialize_board_setup(
        self,
        *,
        copper_layers: int,
        expected_revision: int,
        board: str = ...,
        resolve_existing_footprints: bool = ...,
        setup: PcbInitializeBoardSetupSetup = ...,
        silkscreen: PcbInitializeBoardSetupSilkscreen = ...,
    ) -> CommandResult: ...
    def initialize_update_baseline(
        self,
        *,
        expected_revision: int,
        board: str = ...,
    ) -> CommandResult: ...
    def inspect_layer_groups(
        self,
        *,
        board: str = ...,
    ) -> CommandResult: ...
    def inspect_region(
        self,
        *,
        bounds: PcbInspectRegionBounds,
        board: str = ...,
        expected_revision: int = ...,
        kinds: list[Literal["arcs", "footprints", "pads", "tracks", "vias", "zones"]] = ...,
        layer: str = ...,
        limit: int = ...,
        max_bytes: int = ...,
        offset: int = ...,
    ) -> CommandResult: ...
    def inspect_zone_fill(
        self,
        *,
        board: str = ...,
        geometry: bool = ...,
        max_points: int = ...,
        region: PcbInspectZoneFillRegion = ...,
        zones: list[str] = ...,
    ) -> CommandResult: ...
    def measure_routes(
        self,
        *,
        target: PcbMeasureRoutesTargetDerived | PcbMeasureRoutesTargetPersistent,
        board: str = ...,
        from_: PcbMeasureRoutesFrom = ...,
        to: PcbMeasureRoutesTo = ...,
    ) -> CommandResult:
        """Wire parameters: `from_` -> `"from"`."""
        ...
    def merge_tracks(
        self,
        *,
        board: str,
        expected_revision: int,
        tracks: list[str],
        dry_run: bool = ...,
    ) -> CommandResult: ...
    def move_items(
        self,
        *,
        dx_nm: int,
        dy_nm: int,
        expected_revision: int,
        items: PcbMoveItemsItems,
        board: str = ...,
        preserve_contacts: bool = ...,
    ) -> CommandResult: ...
    def move_tracks(
        self,
        *,
        dx_nm: int,
        dy_nm: int,
        expected_revision: int,
        board: str = ...,
        tracks: list[str] = ...,
        vias: list[str] = ...,
    ) -> CommandResult: ...
    def paste(
        self,
        *,
        expected_revision: int,
        text: str,
        x_nm: int,
        y_nm: int,
        board: str = ...,
        layers: dict[str, str] = ...,
        net_name_suffix: str = ...,
        references: Literal["preserve", "renumber"] = ...,
        reuse_components: bool = ...,
        rotation: Literal[0, 90, 180, 270] = ...,
        schematic_targets: dict[str, PcbPasteSchematicTargetsValue] = ...,
    ) -> CommandResult: ...
    def place_assigned_footprint(
        self,
        *,
        component: str,
        expected_revision: int,
        x_nm: int,
        y_nm: int,
        board: str = ...,
    ) -> CommandResult: ...
    def place_assigned_footprints(
        self,
        *,
        components: list[str],
        expected_revision: int,
        x_nm: int,
        y_nm: int,
        board: str = ...,
        rotation: Literal[0, 90, 180, 270] = ...,
    ) -> CommandResult: ...
    def place_footprint(
        self,
        *,
        definition: Literal["capacitor-0402", "capacitor-0603", "generic-through-hole-2", "header-1x02-254", "header-1x03-254", "header-1x04-254", "header-1x06-254", "header-1x08-254", "header-2x03-254", "led-0402", "resistor-0402", "resistor-0603", "resistor-0805", "resistor-1206", "sod123", "soic8", "sot23", "sot323", "sot563"],
        expected_revision: int,
        symbol: str,
        x_nm: int,
        y_nm: int,
        board: str = ...,
        mapping: dict[str, list[str] | str] = ...,
        pin_1_pad: Literal[1, 2] = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def place_near_pad(
        self,
        *,
        anchor_footprint: str,
        anchor_pad: str,
        expected_revision: int,
        footprint: str,
        board: str = ...,
        direction: Literal["above", "auto", "below", "left", "right"] = ...,
        gap_nm: int = ...,
        rotation: int = ...,
        side: Literal["back", "front"] = ...,
    ) -> CommandResult: ...
    def placement_report(
        self,
        *,
        board: str = ...,
        footprints: list[str] = ...,
        limit: int = 20,
    ) -> CommandResult: ...
    def plan_route(
        self,
        *,
        from_: PcbPlanRouteFrom,
        layer: str,
        to: PcbPlanRouteTo,
        board: str = ...,
        budget: int = ...,
        expected_revision: int = ...,
        fixed: list[PcbPlanRouteFixedItemSegment | PcbPlanRouteFixedItemVia] = ...,
        flipped: bool = ...,
        merge_same_net: bool = ...,
        mode: Literal["highlight", "shove", "shove_vias", "walkaround"] = ...,
        posture: Literal["diagonal", "orthogonal"] = ...,
        previous: list[PcbPlanRoutePreviousItem] = ...,
        width_nm: int = ...,
    ) -> CommandResult:
        """Wire parameters: `from_` -> `"from"`."""
        ...
    def prepare_coordinate_paste(
        self,
        *,
        closed: bool,
        expected_revision: int,
        text: str,
        units: Literal["mil", "mm"],
        invert_y: bool = ...,
    ) -> CommandResult: ...
    def preview_assembly_profile(
        self,
        *,
        board: str,
        expected_revision: int,
        profile: str,
        revision: int | None,
    ) -> CommandResult: ...
    def preview_board_setup(
        self,
        *,
        expected_revision: int,
        setup: PcbPreviewBoardSetupSetup,
        board: str = ...,
        resolve_existing_footprints: bool = ...,
        silkscreen: PcbPreviewBoardSetupSilkscreen = ...,
    ) -> CommandResult: ...
    def preview_relation(
        self,
        *,
        expected_revision: int,
        intent: PcbPreviewRelationIntentPartSetSelection | PcbPreviewRelationIntentPcbAddDrawing | PcbPreviewRelationIntentPcbAlignFootprints | PcbPreviewRelationIntentPcbAssignFootprint | PcbPreviewRelationIntentPcbCut | PcbPreviewRelationIntentPcbDeleteDrawing | PcbPreviewRelationIntentPcbDeleteFootprints | PcbPreviewRelationIntentPcbDeleteItems | PcbPreviewRelationIntentPcbMoveItems | PcbPreviewRelationIntentPcbSetDrawing | PcbPreviewRelationIntentPcbSetFootprintTransform | PcbPreviewRelationIntentPcbSetPadProperties | PcbPreviewRelationIntentPcbSetPlacementOrigin | PcbPreviewRelationIntentSchematicCut | PcbPreviewRelationIntentSchematicDeleteItems | PcbPreviewRelationIntentSchematicDeleteSymbol | PcbPreviewRelationIntentSheetDelete,
        remap_choices: list[PcbPreviewRelationRemapChoicesItem] = ...,
    ) -> CommandResult: ...
    def preview_update(
        self,
        *,
        expected_revision: int,
        board: str = ...,
        remap_choices: list[PcbPreviewUpdateRemapChoicesItem] = ...,
    ) -> CommandResult: ...
    def refill_zones(
        self,
        *,
        board: str = ...,
    ) -> CommandResult: ...
    def relations(
        self,
        *,
        board: str = ...,
    ) -> CommandResult: ...
    def reshape_tracks(
        self,
        *,
        expected_revision: int,
        tracks: list[PcbReshapeTracksTracksItem],
        allow_clearance_violations: bool = ...,
        allow_copper_collisions: bool = ...,
        board: str = ...,
        mode: Literal["highlight", "shove", "shove_vias", "walkaround"] = ...,
    ) -> CommandResult: ...
    def route_quality_report(
        self,
        *,
        board: str = ...,
        limit: int = ...,
        region: PcbRouteQualityReportRegion = ...,
        target: PcbRouteQualityReportTargetDerived | PcbRouteQualityReportTargetPersistent = ...,
    ) -> CommandResult: ...
    def route_rules(
        self,
        *,
        at: PcbRouteRulesAt,
        board: str = ...,
        layer: str = ...,
    ) -> CommandResult: ...
    def set_arc_tracks(
        self,
        *,
        arcs: list[PcbSetArcTracksArcsItem],
        board: str,
        expected_revision: int,
        dry_run: bool = ...,
    ) -> CommandResult: ...
    def set_assembly_profile(
        self,
        *,
        content: PcbSetAssemblyProfileContent | None,
        expected_revision: int,
        profile: str = ...,
    ) -> CommandResult: ...
    def set_board_setup(
        self,
        *,
        expected_revision: int,
        setup: PcbSetBoardSetupSetup,
        board: str = ...,
        plan_token: str = ...,
        resolve_existing_footprints: bool = ...,
        silkscreen: PcbSetBoardSetupSilkscreen = ...,
    ) -> CommandResult: ...
    def set_copper_locked(
        self,
        *,
        board: str,
        expected_revision: int,
        locked: bool,
        tracks: list[str] = ...,
        vias: list[str] = ...,
    ) -> CommandResult: ...
    def set_drawing(
        self,
        *,
        closed: bool,
        drawing: str,
        expected_revision: int,
        points: list[PcbSetDrawingPointsItem],
        board: str = ...,
        filled: bool = ...,
        stroke_nm: int = ...,
        text: PcbSetDrawingText = ...,
    ) -> CommandResult: ...
    def set_footprint_reference_offset(
        self,
        *,
        expected_revision: int,
        footprint: str,
        offset: PcbSetFootprintReferenceOffsetOffset,
        board: str = ...,
    ) -> CommandResult: ...
    def set_footprint_reference_text(
        self,
        *,
        appearance: PcbSetFootprintReferenceTextAppearance | None,
        expected_revision: int,
        footprint: str,
        board: str = ...,
        offset: PcbSetFootprintReferenceTextOffset = ...,
    ) -> CommandResult: ...
    def set_footprint_transform(
        self,
        *,
        expected_revision: int,
        footprint: str,
        rotation: int,
        x_nm: int,
        y_nm: int,
        board: str = ...,
        dry_run: bool = ...,
        side: Literal["back", "front"] = ...,
    ) -> CommandResult: ...
    def set_output_recipe(
        self,
        *,
        content: PcbSetOutputRecipeContentGerberLayers | PcbSetOutputRecipeContentWithDrillTrue | None,
        expected_revision: int,
        recipe: str,
    ) -> CommandResult: ...
    def set_pad_properties(
        self,
        *,
        expected_revision: int,
        footprint: str,
        pad: str,
        properties: dict[str, Any] | None,
        board: str = ...,
    ) -> CommandResult: ...
    def set_placement_origin(
        self,
        *,
        board: str,
        expected_revision: int,
        origin: PcbSetPlacementOriginOriginBoardZero | PcbSetPlacementOriginOriginOutlineLowerLeft | PcbSetPlacementOriginOriginPoint | None,
    ) -> CommandResult: ...
    def set_rules(
        self,
        *,
        board: str,
        expected_revision: int,
        rules: PcbSetRulesRules | None,
        hole_spacing: PcbSetRulesHoleSpacing = ...,
    ) -> CommandResult: ...
    def set_silkscreen(
        self,
        *,
        expected_revision: int,
        settings: PcbSetSilkscreenSettings,
        board: str = ...,
    ) -> CommandResult: ...
    def set_test_point(
        self,
        *,
        board: str,
        expected_revision: int,
        purpose: Literal["assembly", "fabrication"],
        sides: Literal["both", "bottom", "top"] | None,
        target: PcbSetTestPointTargetPad | PcbSetTestPointTargetVia,
    ) -> CommandResult: ...
    def set_track_width(
        self,
        *,
        expected_revision: int,
        tracks: list[str],
        width_nm: int,
        board: str = ...,
    ) -> CommandResult: ...
    def set_via_net(
        self,
        *,
        expected_revision: int,
        vias: list[str],
        automatic: bool = ...,
        board: str = ...,
        target: PcbSetViaNetTargetDerived | PcbSetViaNetTargetPersistent = ...,
    ) -> CommandResult: ...
    def set_via_protection(
        self,
        *,
        board: str,
        expected_revision: int,
        protection: Literal["filled", "filled_capped", "open", "plugged", "tented", "tented_bottom", "tented_top"] | None,
        board_default: bool = ...,
        vias: list[str] = ...,
    ) -> CommandResult: ...
    def set_via_size(
        self,
        *,
        expected_revision: int,
        via_diameter_nm: int,
        via_drill_nm: int,
        vias: list[str],
        board: str = ...,
    ) -> CommandResult: ...
    def set_zone(
        self,
        *,
        expected_revision: int,
        zone: str,
        board: str = ...,
        holes: list[list[PcbSetZoneHolesItemItem]] = ...,
        layer: str = ...,
        net: str = ...,
        options: PcbSetZoneOptions = ...,
        points: list[PcbSetZonePointsItem] = ...,
        target: PcbSetZoneTargetDerived | PcbSetZoneTargetPersistent = ...,
    ) -> CommandResult: ...
    def unfill_zones(
        self,
        *,
        board: str = ...,
    ) -> CommandResult: ...
    def unroute_connection(
        self,
        *,
        board: str,
        expected_revision: int,
        from_: PcbUnrouteConnectionFrom,
        to: PcbUnrouteConnectionTo,
        dry_run: bool = ...,
    ) -> CommandResult:
        """Wire parameters: `from_` -> `"from"`."""
        ...
    def voltage_drop_context(
        self,
        *,
        board: str,
        track: str,
    ) -> CommandResult: ...

class _ProjectNamespace:
    """Project commands in the `project` namespace."""
    def adopt_lifecycle(
        self,
        *,
        assertion: str,
        assertion_revision: int,
        digest: str,
        expected_revision: int,
        library: str,
        dry_run: bool = ...,
        policy: ProjectAdoptLifecyclePolicy = ...,
    ) -> CommandResult: ...
    def bom(
        self,
        *,
        grouped: bool = ...,
        variant: str | None = ...,
    ) -> CommandResult: ...
    def compare_netlist(
        self,
        *,
        netlist: str,
    ) -> CommandResult: ...
    def create_variant(
        self,
        *,
        expected_revision: int,
        name: str,
        variant: str,
    ) -> CommandResult: ...
    def delete_variant(
        self,
        *,
        expected_revision: int,
        variant: str,
    ) -> CommandResult: ...
    def export_bom(
        self,
        *,
        format: Literal["csv", "html", "tsv", "xlsx"],
        grouped: bool = ...,
        variant: str | None = ...,
    ) -> CommandResult: ...
    def export_netlist(
        self,
        *,
        dry_run: bool = ...,
    ) -> CommandResult: ...
    def import_kicad_schematic(
        self,
        *,
        text: str,
        name: str = ...,
    ) -> CommandResult: ...
    def inspect_lifecycle(self) -> CommandResult: ...
    def inspect_variants(self) -> CommandResult: ...
    def new(
        self,
        *,
        create_board: bool = ...,
        name: str = ...,
    ) -> CommandResult: ...
    def rename(
        self,
        *,
        name: str,
    ) -> CommandResult: ...
    def rename_variant(
        self,
        *,
        expected_revision: int,
        name: str,
        variant: str,
    ) -> CommandResult: ...
    def set_variant_population(
        self,
        *,
        expected_revision: int,
        population: dict[str, bool | None],
        variant: str,
    ) -> CommandResult: ...

class _SchematicNamespace:
    """Project commands in the `schematic` namespace."""
    def add_hierarchical_label(
        self,
        *,
        direction: Literal["bidirectional", "input", "output", "passive", "tri_state"],
        expected_revision: int,
        name: str,
        x_nm: int,
        y_nm: int,
        sheet: str = ...,
    ) -> CommandResult: ...
    def attach_junction(
        self,
        *,
        expected_revision: int,
        junction: str,
        to: SchematicAttachJunctionToJunction | SchematicAttachJunctionToLabel | SchematicAttachJunctionToNetLabel | SchematicAttachJunctionToSheetPin | SchematicAttachJunctionToVariant1 | SchematicAttachJunctionToVariant3,
        auto_heal: bool = True,
        sheet: str = ...,
    ) -> CommandResult: ...
    def break_wire(
        self,
        *,
        at: SchematicBreakWireAt,
        expected_revision: int,
        wire: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def check_no_connects(self) -> CommandResult: ...
    def check_overlaps(self) -> CommandResult: ...
    def clean_up_wires(
        self,
        *,
        expected_revision: int,
        items: SchematicCleanUpWiresItems,
        sheet: str = ...,
    ) -> CommandResult: ...
    def complete_packages(
        self,
        *,
        expected_revision: int,
        dry_run: bool = ...,
        scope: Literal["none", "project", "sheet"] = "none",
        sheet: str = ...,
    ) -> CommandResult: ...
    def connect_pins(
        self,
        *,
        expected_revision: int,
        from_: SchematicConnectPinsFrom,
        to: SchematicConnectPinsTo,
        sheet: str = ...,
    ) -> CommandResult:
        """Wire parameters: `from_` -> `"from"`."""
        ...
    def copy(
        self,
        *,
        expected_revision: int,
        items: SchematicCopyItems,
        objects: list[str] = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def create_sheet(
        self,
        *,
        expected_revision: int,
        name: str,
        x_nm: int,
        y_nm: int,
        sheet: str = ...,
    ) -> CommandResult: ...
    def cut(
        self,
        *,
        expected_revision: int,
        items: SchematicCutItems,
        objects: list[str] = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def delete_hierarchical_label(
        self,
        *,
        expected_revision: int,
        id: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def delete_items(
        self,
        *,
        expected_revision: int,
        items: SchematicDeleteItemsItems,
        sheet: str = ...,
    ) -> CommandResult: ...
    def delete_net_label(
        self,
        *,
        expected_revision: int,
        id: str,
        dry_run: bool = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def delete_symbol(
        self,
        *,
        expected_revision: int,
        symbol: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def delete_text(
        self,
        *,
        expected_revision: int,
        id: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def delete_wire(
        self,
        *,
        expected_revision: int,
        wire: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def delete_wire_segment(
        self,
        *,
        at: SchematicDeleteWireSegmentAt,
        expected_revision: int,
        wire: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def draw_wire(
        self,
        *,
        bends: list[SchematicDrawWireBendsItem],
        expected_revision: int,
        from_: SchematicDrawWireFromJunction | SchematicDrawWireFromLabel | SchematicDrawWireFromNetLabel | SchematicDrawWireFromSheetPin | SchematicDrawWireFromVariant1 | SchematicDrawWireFromVariant3 | SchematicDrawWireFromVariant4,
        to: SchematicDrawWireToJunction | SchematicDrawWireToLabel | SchematicDrawWireToNetLabel | SchematicDrawWireToSheetPin | SchematicDrawWireToVariant1 | SchematicDrawWireToVariant3 | SchematicDrawWireToVariant4,
        auto_heal: bool = True,
        sheet: str = ...,
    ) -> CommandResult:
        """Wire parameters: `from_` -> `"from"`."""
        ...
    def edit_hierarchical_label(
        self,
        *,
        direction: Literal["bidirectional", "input", "output", "passive", "tri_state"],
        expected_revision: int,
        id: str,
        name: str,
        x_nm: int,
        y_nm: int,
        sheet: str = ...,
    ) -> CommandResult: ...
    def erc_report(self) -> CommandResult: ...
    def heal_wires(
        self,
        *,
        expected_revision: int,
        items: SchematicHealWiresItems,
        sheet: str = ...,
    ) -> CommandResult: ...
    def inspect_bus_members(
        self,
        *,
        id: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def join_wires(
        self,
        *,
        expected_revision: int,
        other: str,
        wire: str,
        at: SchematicJoinWiresAt = ...,
        dry_run: bool = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def mirror_items(
        self,
        *,
        axis: Literal["horizontal", "vertical"],
        expected_revision: int,
        items: SchematicMirrorItemsItems,
        sheet: str = ...,
    ) -> CommandResult: ...
    def mirror_symbol(
        self,
        *,
        axis: Literal["horizontal", "vertical"],
        expected_revision: int,
        symbol: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def move_items(
        self,
        *,
        dx_nm: int,
        dy_nm: int,
        expected_revision: int,
        items: SchematicMoveItemsItems,
        auto_heal: bool = True,
        disconnect: bool = False,
        sheet: str = ...,
    ) -> CommandResult: ...
    def move_junction(
        self,
        *,
        expected_revision: int,
        junction: str,
        to: SchematicMoveJunctionTo,
        auto_heal: bool = True,
        sheet: str = ...,
    ) -> CommandResult: ...
    def move_sheet(
        self,
        *,
        expected_revision: int,
        id: str,
        x_nm: int,
        y_nm: int,
        sheet: str = ...,
    ) -> CommandResult: ...
    def move_sheet_pin(
        self,
        *,
        expected_revision: int,
        id: str,
        pin: str,
        x_nm: int,
        y_nm: int,
        sheet: str = ...,
    ) -> CommandResult: ...
    def move_symbol(
        self,
        *,
        expected_revision: int,
        symbol: str,
        x_nm: int,
        y_nm: int,
        auto_heal: bool = True,
        disconnect: bool = False,
        rotation: Literal[0, 90, 180, 270] = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def move_wire_corner(
        self,
        *,
        at: SchematicMoveWireCornerAt,
        expected_revision: int,
        to: SchematicMoveWireCornerTo,
        wire: str,
        auto_heal: bool = True,
        sheet: str = ...,
    ) -> CommandResult: ...
    def move_wire_segment(
        self,
        *,
        at: SchematicMoveWireSegmentAt,
        expected_revision: int,
        to: SchematicMoveWireSegmentTo,
        wire: str,
        auto_heal: bool = True,
        connect_ends: list[str] = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def paste(
        self,
        *,
        expected_revision: int,
        text: str,
        x_nm: int,
        y_nm: int,
        net_name_suffix: str = ...,
        references: Literal["preserve", "renumber"] = ...,
        reuse_sheets: bool = ...,
        rotation: Literal[0, 90, 180, 270] = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def place_net_label(
        self,
        *,
        expected_revision: int,
        name: str,
        style: Literal["bus", "global", "local"],
        x_nm: int,
        y_nm: int,
        dry_run: bool = ...,
        rotation: Literal[0, 90, 180, 270] = ...,
        shape: Literal["bidirectional", "input", "output", "passive", "tri_state"] | None = ...,
        sheet: str = ...,
        text: SchematicPlaceNetLabelText = ...,
    ) -> CommandResult: ...
    def place_part(
        self,
        *,
        definition: str,
        definition_digest: str,
        definition_revision: int,
        expected_revision: int,
        library: str,
        x_nm: int,
        y_nm: int,
        auto_heal: bool = True,
        manufacturer: SchematicPlacePartManufacturer | None = ...,
        manufacturer_digest: str = ...,
        package: str | None = ...,
        requirements: dict[str, SchematicPlacePartRequirementsValueOneOf | SchematicPlacePartRequirementsValueRange | SchematicPlacePartRequirementsValueVariant1] = ...,
        rotation: Literal[0, 90, 180, 270] = ...,
        sheet: str = ...,
        unit: str = ...,
        value: str = ...,
    ) -> CommandResult: ...
    def place_resistor(
        self,
        *,
        expected_revision: int,
        x_nm: int,
        y_nm: int,
        auto_heal: bool = True,
        sheet: str = ...,
    ) -> CommandResult: ...
    def place_sheet(
        self,
        *,
        child: str,
        expected_revision: int,
        x_nm: int,
        y_nm: int,
        sheet: str = ...,
    ) -> CommandResult: ...
    def place_symbol(
        self,
        *,
        definition: str,
        expected_revision: int,
        x_nm: int,
        y_nm: int,
        auto_heal: bool = True,
        definition_digest: str = ...,
        definition_revision: int = ...,
        library: str = ...,
        rotation: Literal[0, 90, 180, 270] = ...,
        sheet: str = ...,
        unit: str = ...,
        value: str = ...,
    ) -> CommandResult: ...
    def place_text(
        self,
        *,
        expected_revision: int,
        text: str,
        x_nm: int,
        y_nm: int,
        align: Literal["end", "middle", "start"] = ...,
        height_nm: int = ...,
        rotation: Literal[0, 90, 180, 270] = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def place_unit(
        self,
        *,
        component: str,
        expected_revision: int,
        unit: str,
        x_nm: int,
        y_nm: int,
        auto_heal: bool = True,
        rotation: Literal[0, 90, 180, 270] = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def prepare_text_paste(
        self,
        *,
        expected_revision: int,
        spacing_nm: int,
        style: Literal["global", "local"],
        text: str,
        net_name_suffix: str = ...,
    ) -> CommandResult: ...
    def preview_split_sheet(
        self,
        *,
        items: SchematicPreviewSplitSheetItems,
        name: str,
        expected_revision: int = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def preview_wire_cleanup(
        self,
        *,
        items: SchematicPreviewWireCleanupItems,
        expected_revision: int = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def remove_sheet(
        self,
        *,
        expected_revision: int,
        id: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def resize_sheet(
        self,
        *,
        expected_revision: int,
        height_nm: int,
        id: str,
        width_nm: int,
        x_nm: int,
        y_nm: int,
        sheet: str = ...,
    ) -> CommandResult: ...
    def rotate_symbol(
        self,
        *,
        expected_revision: int,
        symbol: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def run_erc(self) -> CommandResult: ...
    def set_net_label(
        self,
        *,
        expected_revision: int,
        id: str,
        name: str,
        style: Literal["bus", "global", "local"],
        x_nm: int,
        y_nm: int,
        auto_heal: bool = True,
        dry_run: bool = ...,
        keep_connected: bool = False,
        rotation: Literal[0, 90, 180, 270] = ...,
        shape: Literal["bidirectional", "input", "output", "passive", "tri_state"] | None = ...,
        sheet: str = ...,
        text: SchematicSetNetLabelText = ...,
    ) -> CommandResult: ...
    def set_no_connect(
        self,
        *,
        expected_revision: int,
        marked: bool,
        target: SchematicSetNoConnectTargetJunction | SchematicSetNoConnectTargetVariant1,
    ) -> CommandResult: ...
    def set_symbol_fields(
        self,
        *,
        expected_revision: int,
        symbol: str,
        auto_heal: bool = True,
        designator_locked: bool = ...,
        dry_run: bool = ...,
        field_layout: dict[str, SchematicSetSymbolFieldsFieldLayoutValue] = ...,
        metadata: SchematicSetSymbolFieldsMetadata = ...,
        reference: str = ...,
        rotation: Literal[0, 90, 180, 270] = ...,
        sheet: str = ...,
        value: str = ...,
        x_nm: int = ...,
        y_nm: int = ...,
    ) -> CommandResult: ...
    def set_text(
        self,
        *,
        expected_revision: int,
        id: str,
        text: str,
        x_nm: int,
        y_nm: int,
        align: Literal["end", "middle", "start"] = ...,
        height_nm: int = ...,
        rotation: Literal[0, 90, 180, 270] = ...,
        sheet: str = ...,
    ) -> CommandResult: ...
    def slice_wire(
        self,
        *,
        at: SchematicSliceWireAt,
        expected_revision: int,
        wire: str,
        sheet: str = ...,
    ) -> CommandResult: ...
    def split_sheet(
        self,
        *,
        expected_revision: int,
        items: SchematicSplitSheetItems,
        name: str,
        sheet: str = ...,
        x_nm: int = ...,
        y_nm: int = ...,
    ) -> CommandResult:
        """Dependent required: `x_nm` requires `y_nm`; `y_nm` requires `x_nm`."""
        ...

class _SheetNamespace:
    """Project commands in the `sheet` namespace."""
    def create(
        self,
        *,
        expected_revision: int,
        name: str,
    ) -> CommandResult: ...
    def delete(
        self,
        *,
        expected_revision: int,
        sheet: str,
    ) -> CommandResult: ...
    def rename(
        self,
        *,
        expected_revision: int,
        name: str,
        sheet: str,
    ) -> CommandResult: ...
    def set_page(
        self,
        *,
        expected_revision: int,
        orientation: Literal["landscape", "portrait"],
        paper: Literal["a0", "a1", "a2", "a3", "a4"],
        sheet: str,
        at: SheetSetPageAt = ...,
    ) -> CommandResult: ...
    def set_template(
        self,
        *,
        expected_revision: int,
        sheet: str,
        template: SheetSetTemplateTemplate | None,
    ) -> CommandResult: ...

class _TemplateNamespace:
    """Project commands in the `template` namespace."""
    def list(self) -> CommandResult: ...

class _UiNamespace:
    """Live-editor window commands in the `ui` namespace (scope: `window`)."""
    def at(
        self,
        *,
        handle: str,
        window: int,
    ) -> CommandResult: ...
    def cancel(self) -> CommandResult: ...
    def click(
        self,
        *,
        target: UiClickTargetHandle | UiClickTargetVariant2,
        window: int,
        button: Literal["left", "middle", "right"] = "left",
        layout: int = ...,
        modifiers: UiClickModifiers = ...,
    ) -> CommandResult: ...
    def drag(
        self,
        *,
        from_: UiDragFromHandle | UiDragFromVariant2,
        steps: int,
        to: UiDragToHandle | UiDragToVariant2,
        window: int,
        button: Literal["left", "middle", "right"] = "left",
        layout: int = ...,
        modifiers: UiDragModifiers = ...,
    ) -> CommandResult:
        """Wire parameters: `from_` -> `"from"`."""
        ...
    def handles(
        self,
        *,
        window: int,
        prefix: str = ...,
    ) -> CommandResult: ...
    def inspect(self) -> CommandResult: ...
    def key(
        self,
        *,
        key: str,
        window: int,
        layout: int = ...,
        modifiers: UiKeyModifiers = ...,
    ) -> CommandResult: ...
    def move(
        self,
        *,
        target: UiMoveTargetHandle | UiMoveTargetVariant2,
        window: int,
        layout: int = ...,
    ) -> CommandResult: ...
    def project(
        self,
        *,
        at: UiProjectAt,
        view: int,
    ) -> CommandResult: ...
    def resize(
        self,
        *,
        height: int | float,
        width: int | float,
        window: int,
    ) -> CommandResult: ...
    def screenshot(
        self,
        *,
        window: int,
        max_side: int = 2048,
        view: int = ...,
    ) -> CommandResult: ...
    def scroll(
        self,
        *,
        delta_x: int | float,
        delta_y: int | float,
        target: UiScrollTargetHandle | UiScrollTargetVariant2,
        window: int,
        layout: int = ...,
        modifiers: UiScrollModifiers = ...,
    ) -> CommandResult: ...
    def text(
        self,
        *,
        text: str,
        window: int,
        layout: int = ...,
    ) -> CommandResult: ...
    def window(
        self,
        *,
        window: int,
    ) -> CommandResult: ...

class _ViewNamespace:
    """Live-editor window commands in the `view` namespace (scope: `window`)."""
    def center(
        self,
        *,
        at: ViewCenterAt,
        view: int,
    ) -> CommandResult: ...
    def close(
        self,
        *,
        view: int,
    ) -> CommandResult: ...
    def detach(
        self,
        *,
        view: int,
    ) -> CommandResult: ...
    def dock(
        self,
        *,
        view: int,
        beside: int = ...,
        scope: Literal["pane", "window"] = ...,
        side: Literal["bottom", "left", "right", "top"] = ...,
    ) -> CommandResult: ...
    def fit(
        self,
        *,
        view: int,
    ) -> CommandResult: ...
    def focus(
        self,
        *,
        view: int,
    ) -> CommandResult: ...
    def highlight_net(
        self,
        *,
        expected_revision: int,
        history_root_revision: int,
        target: ViewHighlightNetTargetClear | ViewHighlightNetTargetCopper | ViewHighlightNetTargetNet | ViewHighlightNetTargetPad | ViewHighlightNetTargetWire,
        view: int,
    ) -> CommandResult: ...
    def locate_track(
        self,
        *,
        board: str,
        expected_revision: int,
        history_root_revision: int,
        track: str,
        view: int,
    ) -> CommandResult: ...
    def navigate_layer(
        self,
        *,
        direction: Literal["back", "front", "next", "previous"],
        view: int,
    ) -> CommandResult: ...
    def open_beside(
        self,
        *,
        view: int,
        beside: int = ...,
        side: Literal["bottom", "left", "right", "top"] = ...,
    ) -> CommandResult: ...
    def open_sheet(
        self,
        *,
        sheet: str,
        view: int,
    ) -> CommandResult: ...
    def open_window(
        self,
        *,
        view: int,
    ) -> CommandResult: ...
    def reorder(
        self,
        *,
        target: int,
        view: int,
    ) -> CommandResult: ...
    def select(
        self,
        *,
        items: ViewSelectItems,
        view: int,
    ) -> CommandResult: ...
    def select_footprints(
        self,
        *,
        footprints: list[str],
        view: int,
        element: Literal["footprint", "reference"] = ...,
    ) -> CommandResult: ...
    def select_inspection(
        self,
        *,
        expected_revision: int,
        history_root_revision: int,
        targets: list[ViewSelectInspectionTargetsItemPad | ViewSelectInspectionTargetsItemTerminal],
        view: int,
        mode: Literal["add", "replace", "toggle"] = ...,
    ) -> CommandResult: ...
    def set_board_flipped(
        self,
        *,
        flipped: bool,
        view: int,
    ) -> CommandResult: ...
    def set_grid(
        self,
        *,
        view: int,
        snap: bool = ...,
        spacing_nm: int = ...,
    ) -> CommandResult: ...
    def set_layer(
        self,
        *,
        layer: str,
        view: int,
        active: bool = ...,
        visible: bool = ...,
    ) -> CommandResult: ...
    def set_layer_color(
        self,
        *,
        color: str | None,
        layer: str,
        view: int,
    ) -> CommandResult: ...
    def set_layer_visibility(
        self,
        *,
        mode: Literal["active", "all"],
        view: int,
    ) -> CommandResult: ...
    def set_net_color(
        self,
        *,
        color: str | None,
        net: str,
        view: int,
    ) -> CommandResult: ...
    def set_net_colors_visibility(
        self,
        *,
        view: int,
        visible: bool,
    ) -> CommandResult: ...
    def set_net_names_visibility(
        self,
        *,
        view: int,
        visible: bool,
    ) -> CommandResult: ...
    def set_panel_position(
        self,
        *,
        panel: Literal["layers", "preview", "properties", "selection_filters"],
        position: Literal["floating", "left", "right"],
        view: int,
        height: int = ...,
        width: int = ...,
        x: int = ...,
        y: int = ...,
    ) -> CommandResult: ...
    def set_ratsnest_visibility(
        self,
        *,
        view: int,
        visible: bool,
    ) -> CommandResult: ...
    def set_render_card(
        self,
        *,
        card: Literal["browser", "layers", "visibility_filters"],
        collapsed: bool,
        view: int,
    ) -> CommandResult: ...
    def set_render_orientation(
        self,
        *,
        orientation: Literal["back", "bottom", "front", "isometric", "left", "right", "top"],
        view: int,
    ) -> CommandResult: ...
    def set_render_visibility(
        self,
        *,
        filter: Literal["layout_copper_colors", "plating", "pours", "smd", "substrate", "through_hole", "tracks", "vias"],
        view: int,
        visible: bool,
    ) -> CommandResult: ...
    def set_selection_filters(
        self,
        *,
        view: int,
        collapsed: bool = ...,
        footprints: bool = ...,
        graphics: bool = ...,
        include_locked: bool = ...,
        labels: bool = ...,
        no_connects: bool = ...,
        open: bool = ...,
        pads: bool = ...,
        pins: bool = ...,
        sheets: bool = ...,
        symbols: bool = ...,
        tracks: bool = ...,
        vias: bool = ...,
        wires: bool = ...,
    ) -> CommandResult: ...
    def set_workspace(
        self,
        *,
        view: int,
        workspace: Literal["board", "schematic"],
        placement: Literal["beside", "here", "window"] = ...,
    ) -> CommandResult: ...
    def split(
        self,
        *,
        split: bool,
        view: int,
    ) -> CommandResult: ...
    def zoom(
        self,
        *,
        view: int,
        zoom_percent: int,
    ) -> CommandResult: ...
    def zoom_to_selection(
        self,
        *,
        view: int,
    ) -> CommandResult: ...

class _WindowNamespace:
    """Live-editor window commands in the `window` namespace (scope: `window`)."""
    def close(
        self,
        *,
        window: int,
    ) -> CommandResult: ...
    def set_catalog_mode(
        self,
        *,
        mode: Literal["compact", "expanded"],
        window: int,
        repeat: bool = ...,
    ) -> CommandResult: ...
    def set_panel(
        self,
        *,
        open: bool,
        panel: Literal["browser", "nets", "parts", "properties", "selection_filters"],
        window: int,
    ) -> CommandResult: ...
    def set_ribbon_tab(
        self,
        *,
        tab: Literal["analyze", "capture", "draw", "layout", "libraries", "manage", "manufacture", "route", "sheets", "view"],
        window: int,
    ) -> CommandResult: ...

annotate: _AnnotateNamespace
app: _AppNamespace
arrangement: _ArrangementNamespace
edit: _EditNamespace
electrical_intent: _ElectricalIntentNamespace
file: _FileNamespace
library: _LibraryNamespace
net_classes: _NetClassesNamespace
nets: _NetsNamespace
parameter: _ParameterNamespace
part: _PartNamespace
part_groups: _PartGroupsNamespace
part_instances: _PartInstancesNamespace
pcb: _PcbNamespace
project: _ProjectNamespace
schematic: _SchematicNamespace
sheet: _SheetNamespace
template: _TemplateNamespace
ui: _UiNamespace
view: _ViewNamespace
window: _WindowNamespace
