// DO NOT EDIT: generated from docs/schemas/command-contracts.json
// Regenerate with: python3 scripts/generate_command_interface.py --write
//
// Canonical typed command interface for PCBcraft JavaScript script mode.
// Source contract: command_api_version=1 (208 commands, 95 window_commands).
//
// Calling conventions:
// - Each command is exposed under its exact dot-separated namespace
//   (for example `pcb.add_via({ ... })`, `schematic.draw_wire({ ... })`, `edit.undo()`, `ui.drag({ ... })`).
// - Each command with parameters takes ONE typed options object matching JSON object semantics;
//   commands whose options are all optional may also be called with no arguments.
// - Optional properties use `?:` and may be omitted; `| null` is emitted only when the
//   JSON Schema explicitly accepts `null`.
// - Property names that are not valid JavaScript identifiers are double-quoted.

declare const COMMAND_API_VERSION: 1;

/** JSON object returned by commands without a dedicated result schema. */
interface CommandResult {
    [key: string]: unknown;
}

interface AnnotateApplyParams {
    token: string;
}

interface AnnotatePreviewParams {
    expected_revision?: number;
    sheet?: string;
}

interface AppBoardImageParams {
    action: "cancel" | "preview" | "render";
    view: number;
}

interface AppLibraryBrowseParams {
    browser_width?: number;
    definition_revision?: number;
    fit?: boolean;
    item?: string;
    library?: string;
    pan_x?: number;
    pan_y?: number;
    preview?: "footprint" | "symbol";
    preview_width?: number;
    query?: string;
    scope?: "project" | "sources";
    source?: string;
    tree_action?: "collapse_all" | "expand_all";
    type?: number;
    view: number;
    zoom_percent?: number;
}

interface AppLibraryCatalogEditParams {
    copy?: boolean;
    view: number;
}

interface AppLibraryCloseParams {
    discard?: boolean;
    document: number;
}

interface AppLibraryCopyParams {
    document: number;
}

interface AppLibraryDeleteFootprintParams {
    phase?: "cancel" | "confirm" | "prepare";
    token?: string;
    view: number;
}

interface AppLibraryDeletePartParams {
    phase?: "cancel" | "confirm" | "prepare";
    token?: string;
    view: number;
}

interface AppLibraryDeleteSymbolParams {
    phase?: "cancel" | "confirm" | "prepare";
    token?: string;
    view: number;
}

/** Allows additional properties. */
interface AppLibraryEditAction {
    [key: string]: unknown;
    changes?: Record<string, unknown>[];
    clearance_nm?: number;
    jumper_groups?: AppLibraryEditActionJumperGroupsItem[];
    net_ties?: AppLibraryEditActionNetTiesItem[];
    operation: "array" | "delete" | "duplicate" | "edit_pins" | "generate_courtyard" | "insert" | "metadata" | "paste" | "redo" | "replace" | "replace_many" | "set_footprint_assets" | "set_footprint_fields" | "set_footprint_outline" | "set_footprint_pad_groups" | "set_footprint_process" | "set_footprint_rule_areas" | "set_mechanical_slots" | "set_origin" | "set_user_artwork" | "transform" | "undo";
}

interface AppLibraryEditActionJumperGroupsItem {
    id: string;
    pads: string[];
}

interface AppLibraryEditActionNetTiesItem {
    id: string;
    pads: string[];
}

interface AppLibraryEditParams {
    action: AppLibraryEditAction;
    document: number;
    dry_run?: boolean;
    expected_revision: number;
}

interface AppLibraryFocusParams {
    document?: number;
}

interface AppLibraryForkSelectedParams {
    kind: "footprint" | "symbol";
    view: number;
}

interface AppLibraryNewParams {
    kind: "footprint" | "symbol";
}

type AppLibraryPinRemapParams = AppLibraryPinRemapParamsPreview | AppLibraryPinRemapParamsWithToken;

interface AppLibraryPinRemapParamsPreview {
    document: string;
    expected_revision: string;
    phase: "preview";
    pins: AppLibraryPinRemapPinsItem[];
}

interface AppLibraryPinRemapParamsWithToken {
    document: string;
    expected_revision: string;
    phase: "apply" | "cancel";
    token: string;
}

interface AppLibraryPinRemapPinsItem {
    number: string;
    object: string;
    unit: string;
}

interface AppLibraryPublishParams {
    allow_older?: boolean;
    copy?: boolean;
    document: number;
    expected_revision: number;
    source: string;
}

interface AppLibrarySaveParams {
    document: number;
    export?: boolean;
}

interface AppLibrarySourceParams {
    action: "add" | "delete" | "export" | "new" | "refresh" | "relocate" | "remove";
    source?: string;
    view: number;
}

interface AppLibraryViewCenter {
    x_nm: number;
    y_nm: number;
}

interface AppLibraryViewParams {
    browser?: boolean;
    center?: AppLibraryViewCenter;
    definition?: boolean;
    document: number;
    fit?: boolean;
    grid_spacing_nm?: number;
    properties?: boolean;
    ribbon_tab?: "draw" | "library" | "view";
    selected?: number;
    selected_objects?: number[];
    view?: number;
    zoom_percent?: number;
}

interface AppOpenFabricationPackageParams {
    path: string;
    view: number;
}

interface AppPartEditParams {
    document: number;
    expected_revision: number;
    record: Record<string, unknown>;
}

interface AppPartFocusParams {
    document: number;
}

interface AppPartHistoryParams {
    document: number;
    expected_revision: number;
    redo?: boolean;
}

interface AppPartNewParams {
    symbol?: AppPartNewSymbol;
}

interface AppPartNewSymbol {
    id: string;
    library: string;
    revision: number;
}

interface AppPartOrderableParams {
    part: AppPartOrderablePart;
}

interface AppPartOrderablePart {
    id: string;
    library: string;
    revision: number;
}

interface AppPartReferenceFieldField {
    field: "category" | "part" | "symbol";
}

interface AppPartReferenceFieldVariant2 {
    field: "footprint" | "new_package";
    package: string;
}

interface AppPartReferenceParams {
    document: number;
    expected_revision: number;
    field: AppPartReferenceFieldField | AppPartReferenceFieldVariant2;
    reference?: AppPartReferenceReference;
}

interface AppPartReferenceReference {
    id: string;
    library: string;
    revision: number;
}

interface AppSetFabricationLayerParams {
    filename: string;
    view: number;
    visible: boolean;
}

interface AppSetHomeParams {
    shown: boolean;
}

interface AppSetPreferencesParams {
    autosave_minutes?: 0 | 1 | 5 | 10;
    board_grid_style?: "dots" | "lines" | "off";
    board_grid_visible?: boolean;
    builtin_basic_components?: boolean;
    builtin_power?: boolean;
    grid_opacity_percent?: number;
    middle_drag_zoom?: boolean;
    panel_placement?: "focused_pane" | "window_edges";
    panel_style?: "compact" | "floating";
    placement_filter?: AppSetPreferencesPlacementFilter;
    reverse_zoom?: boolean;
    right_drag_pan?: boolean;
    save_to_project_minutes?: 0 | 1 | 5 | 10;
    scale_percent?: number;
    schematic_canvas_color_dark?: string | null;
    schematic_canvas_color_light?: string | null;
    schematic_grid_outside_paper?: boolean;
    schematic_grid_visible?: boolean;
    schematic_paper_background?: "custom" | "shaded" | "uniform";
    schematic_paper_color_dark?: string | null;
    schematic_paper_color_light?: string | null;
    scroll?: "pan" | "zoom";
    selection_follow?: "both" | "off" | "primary_follows_secondary" | "secondary_follows_primary";
    theme?: "dark" | "light" | "system";
    units?: "mil" | "mm";
    zoom_around?: "center" | "pointer";
    zoom_speed_percent?: number;
}

interface AppSetPreferencesPlacementFilter {
    category?: Record<string, unknown> | null;
    enabled?: boolean;
    footprint?: boolean;
    manufacturer?: boolean;
    parameters?: Record<string, unknown>[];
}

interface AppSetRenderBoardParams {
    board: string;
    view: number;
}

interface AppSetWorkspaceParams {
    placement?: "beside" | "here" | "window";
    view?: number;
    workspace: "board" | "footprint_editor" | "library" | "manufacturing" | "render" | "schematic" | "symbol_editor";
}

interface AppUpdatePcbParams {
    view: number;
}

interface ArrangementCreateParams {
    copy_of?: number;
    name: string;
    single_view?: boolean;
}

interface ArrangementDeleteParams {
    arrangement: number;
}

interface ArrangementRenameParams {
    arrangement: number;
    name: string;
}

interface ArrangementSelectParams {
    arrangement: number;
}

interface ElectricalIntentInspectParams {
    target: ElectricalIntentInspectTargetNet | ElectricalIntentInspectTargetNetClass;
    version: 1;
}

interface ElectricalIntentInspectTargetNet {
    address: ElectricalIntentInspectTargetNetAddress;
    kind: "net";
}

interface ElectricalIntentInspectTargetNetAddress {
    net: string;
    project: string;
    scope: ElectricalIntentInspectTargetNetAddressScope;
}

interface ElectricalIntentInspectTargetNetAddressScope {
    id: string;
    kind: "board" | "schematic";
}

interface ElectricalIntentInspectTargetNetClass {
    class: string;
    kind: "net_class";
    project: string;
}

interface ElectricalIntentSetIntent {
    working_voltage?: ElectricalIntentSetIntentWorkingVoltage | null;
}

interface ElectricalIntentSetIntentWorkingVoltage {
    basis: "dc" | "peak_ac";
    magnitude: ElectricalIntentSetIntentWorkingVoltageMagnitude;
    reference: ElectricalIntentSetIntentWorkingVoltageReferenceEarth | ElectricalIntentSetIntentWorkingVoltageReferenceNet;
}

interface ElectricalIntentSetIntentWorkingVoltageMagnitude {
    unit: "V";
    value: string;
}

interface ElectricalIntentSetIntentWorkingVoltageReferenceEarth {
    kind: "earth";
}

interface ElectricalIntentSetIntentWorkingVoltageReferenceNet {
    address: ElectricalIntentSetIntentWorkingVoltageReferenceNetAddress;
    kind: "net";
}

interface ElectricalIntentSetIntentWorkingVoltageReferenceNetAddress {
    net: string;
    project: string;
    scope: ElectricalIntentSetIntentWorkingVoltageReferenceNetAddressScope;
}

interface ElectricalIntentSetIntentWorkingVoltageReferenceNetAddressScope {
    id: string;
    kind: "board" | "schematic";
}

interface ElectricalIntentSetParams {
    dry_run?: boolean;
    expected_revision: number;
    intent: ElectricalIntentSetIntent;
    target: ElectricalIntentSetTargetNet | ElectricalIntentSetTargetNetClass;
    version: 1;
}

interface ElectricalIntentSetTargetNet {
    address: ElectricalIntentSetTargetNetAddress;
    kind: "net";
}

interface ElectricalIntentSetTargetNetAddress {
    net: string;
    project: string;
    scope: ElectricalIntentSetTargetNetAddressScope;
}

interface ElectricalIntentSetTargetNetAddressScope {
    id: string;
    kind: "board" | "schematic";
}

interface ElectricalIntentSetTargetNetClass {
    class: string;
    kind: "net_class";
    project: string;
}

interface FileAbandonParams {
    operation: number;
}

interface FileArchiveFolderParams {
    path: string;
    trash_source?: boolean;
}

interface FileImportKicadParams {
    board?: string;
    path: string;
}

interface FileOpenExampleParams {
    example: "dual-led" | "sensor-node";
}

interface FileOpenParams {
    path: string;
}

interface FileSaveAsParams {
    format: "archive" | "folder";
    path: string;
}

interface LibraryApplyAdoptionParams {
    expected_revision: number;
    instances: string[];
    preview: string;
}

interface LibraryCheckParams {
    documents: Record<string, string>;
    item?: Record<string, unknown>;
    record?: Record<string, unknown>;
    severity?: LibraryCheckSeverity;
    stage?: "edit" | "place" | "publish";
}

interface LibraryCheckSeverity {
    "package.pad.not_in_footprint"?: "error" | "warning";
    "package.pad.repeated"?: "error" | "warning";
    "package.pad.unaccounted"?: "error" | "warning";
    "package.terminal.unmapped"?: "error" | "warning";
    "pad.number.repeated"?: "error" | "warning";
}

interface LibraryLifecycleAssertionParams {
    assertion: string;
    assertion_revision: number;
    library: string;
}

interface LibraryLoadSourceParams {
    documents: Record<string, string>;
    source: string;
}

interface LibraryParseQuantityParams {
    quantity: "capacitance" | "current" | "frequency" | "inductance" | "length" | "power" | "ratio" | "resistance" | "temperature" | "time" | "voltage";
    value: string;
}

interface LibraryPreparePartPublicationParams {
    allow_older?: boolean;
    base_revision?: number;
    copy?: boolean;
    documents: Record<string, string>;
    record: Record<string, unknown>;
}

interface LibraryPreparePublicationParams {
    allow_older?: boolean;
    base_revision?: number;
    copy?: boolean;
    documents: Record<string, string>;
    item: Record<string, unknown>;
}

interface LibraryPreviewAdoptionParams {
    expected_revision: number;
    instances: string[];
}

interface LibraryPreviewFootprintRevisionParams {
    board: string;
    pad?: string;
    part_instance: string;
}

interface LibraryPreviewPinRemapParams {
    base_revision?: string;
    item: Record<string, unknown>;
    pins: LibraryPreviewPinRemapPinsItem[];
}

interface LibraryPreviewPinRemapPinsItem {
    number: string;
    object: string;
    unit: string;
}

interface LibraryPreviewPinTableMapping {
    electrical_type?: number;
    name?: number;
    number?: number;
    side?: number;
    unit?: number;
}

interface LibraryPreviewPinTableParams {
    delimiter?: "auto" | "comma" | "semicolon" | "tab";
    has_header?: boolean;
    mapping?: LibraryPreviewPinTableMapping;
    text: string;
}

interface LibraryReadSymbolParams {
    definition?: string;
    definition_revision?: number;
    library?: string;
    symbol?: string;
}

interface LibraryRemoveSourceParams {
    source: string;
}

interface LibraryResolvePartParams {
    definition: string;
    definition_revision: number;
    library: string;
}

interface LibrarySearchParams {
    include_older?: boolean;
    kind?: "category" | "footprint" | "manufacturer_part" | "model" | "part" | "symbol";
    query?: string;
}

interface LibraryWhereUsedParams {
    definition: string;
    definition_revision: number;
    kind: "category" | "footprint" | "manufacturer_part" | "model" | "part" | "symbol";
    library: string;
}

interface NetClassesCreateParams {
    expected_revision: number;
    name: string;
    rules: NetClassesCreateRules;
}

interface NetClassesCreateRules {
    clearance_nm?: number;
    edge_clearance_nm?: number;
    max_via_diameter_nm?: number;
    max_via_drill_nm?: number;
    min_annular_ring_nm?: number;
    min_track_width_nm?: number;
    min_via_diameter_nm?: number;
    min_via_drill_nm?: number;
    preferred_track_width_nm?: number;
    preferred_via_diameter_nm?: number;
    preferred_via_drill_nm?: number;
}

interface NetClassesRemoveParams {
    class: string;
    expected_revision: number;
    rebind?: string;
}

interface NetClassesResolveParams {
    board?: string;
    classes: string[];
    other_classes?: string[];
}

interface NetClassesUpdateParams {
    class: string;
    expected_revision: number;
    name: string;
    rules: NetClassesUpdateRules;
}

interface NetClassesUpdateRules {
    clearance_nm?: number;
    edge_clearance_nm?: number;
    max_via_diameter_nm?: number;
    max_via_drill_nm?: number;
    min_annular_ring_nm?: number;
    min_track_width_nm?: number;
    min_via_diameter_nm?: number;
    min_via_drill_nm?: number;
    preferred_track_width_nm?: number;
    preferred_via_diameter_nm?: number;
    preferred_via_drill_nm?: number;
}

interface NetsCreatePairParams {
    dry_run?: boolean;
    expected_revision: number;
    name: string;
    negative: string;
    pair: string;
    positive: string;
}

interface NetsInspectAppearanceParams {
    target: NetsInspectAppearanceTargetDerived | NetsInspectAppearanceTargetPersistent;
}

interface NetsInspectAppearanceTargetDerived {
    anchor: NetsInspectAppearanceTargetDerivedAnchor;
    kind: "derived";
}

interface NetsInspectAppearanceTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: NetsInspectAppearanceTargetDerivedAnchorScope;
    terminal: string;
}

interface NetsInspectAppearanceTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsInspectAppearanceTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: NetsInspectAppearanceTargetPersistentScope;
}

interface NetsInspectAppearanceTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsInspectClassesParams {
    target?: NetsInspectClassesTargetDerived | NetsInspectClassesTargetPersistent;
}

interface NetsInspectClassesTargetDerived {
    anchor: NetsInspectClassesTargetDerivedAnchor;
    kind: "derived";
}

interface NetsInspectClassesTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: NetsInspectClassesTargetDerivedAnchorScope;
    terminal: string;
}

interface NetsInspectClassesTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsInspectClassesTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: NetsInspectClassesTargetPersistentScope;
}

interface NetsInspectClassesTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsPromoteAnchorLabel {
    label: string;
}

interface NetsPromoteAnchorNetLabel {
    net_label: string;
}

interface NetsPromoteAnchorSheetPin {
    sheet_pin: string;
}

interface NetsPromoteAnchorVariant1 {
    symbol: string;
    terminal: string;
}

interface NetsPromoteAnchorVariant5 {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: NetsPromoteAnchorVariant5Scope;
    terminal: string;
}

interface NetsPromoteAnchorVariant5Scope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsPromoteParams {
    anchor: NetsPromoteAnchorLabel | NetsPromoteAnchorNetLabel | NetsPromoteAnchorSheetPin | NetsPromoteAnchorVariant1 | NetsPromoteAnchorVariant5;
    board?: string;
    expected_revision: number;
    sheet?: string;
}

interface NetsRemovePairParams {
    dry_run?: boolean;
    expected_revision: number;
    pair: string;
}

interface NetsResolveAmbiguityAnchorLabel {
    label: string;
}

interface NetsResolveAmbiguityAnchorNetLabel {
    net_label: string;
}

interface NetsResolveAmbiguityAnchorSheetPin {
    sheet_pin: string;
}

interface NetsResolveAmbiguityAnchorVariant1 {
    symbol: string;
    terminal: string;
}

interface NetsResolveAmbiguityAnchorVariant5 {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: NetsResolveAmbiguityAnchorVariant5Scope;
    terminal: string;
}

interface NetsResolveAmbiguityAnchorVariant5Scope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsResolveAmbiguityParams {
    anchor: NetsResolveAmbiguityAnchorLabel | NetsResolveAmbiguityAnchorNetLabel | NetsResolveAmbiguityAnchorSheetPin | NetsResolveAmbiguityAnchorVariant1 | NetsResolveAmbiguityAnchorVariant5;
    board?: string;
    expected_revision: number;
    net: string;
    sheet?: string;
}

interface NetsSetAppearanceAppearance {
    clear?: ("color" | "width_cp")[];
    color?: number[];
    width_cp?: number;
}

interface NetsSetAppearanceParams {
    appearance: NetsSetAppearanceAppearance | null;
    expected_revision: number;
    target: NetsSetAppearanceTargetDerived | NetsSetAppearanceTargetPersistent;
}

interface NetsSetAppearanceTargetDerived {
    anchor: NetsSetAppearanceTargetDerivedAnchor;
    kind: "derived";
}

interface NetsSetAppearanceTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: NetsSetAppearanceTargetDerivedAnchorScope;
    terminal: string;
}

interface NetsSetAppearanceTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsSetAppearanceTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: NetsSetAppearanceTargetPersistentScope;
}

interface NetsSetAppearanceTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsSetClassesParams {
    classes: string[];
    expected_revision: number;
    target: NetsSetClassesTargetDerived | NetsSetClassesTargetPersistent;
}

interface NetsSetClassesTargetDerived {
    anchor: NetsSetClassesTargetDerivedAnchor;
    kind: "derived";
}

interface NetsSetClassesTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: NetsSetClassesTargetDerivedAnchorScope;
    terminal: string;
}

interface NetsSetClassesTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsSetClassesTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: NetsSetClassesTargetPersistentScope;
}

interface NetsSetClassesTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsSetPropertiesChanges {
    add_classes?: string[];
    appearance?: NetsSetPropertiesChangesAppearance | null;
    remove_classes?: string[];
}

interface NetsSetPropertiesChangesAppearance {
    clear?: ("color" | "width_cp")[];
    color?: number[];
    width_cp?: number;
}

interface NetsSetPropertiesParams {
    changes: NetsSetPropertiesChanges;
    expected_revision: number;
    targets: (NetsSetPropertiesTargetsItemDerived | NetsSetPropertiesTargetsItemPersistent)[];
}

interface NetsSetPropertiesTargetsItemDerived {
    anchor: NetsSetPropertiesTargetsItemDerivedAnchor;
    kind: "derived";
}

interface NetsSetPropertiesTargetsItemDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: NetsSetPropertiesTargetsItemDerivedAnchorScope;
    terminal: string;
}

interface NetsSetPropertiesTargetsItemDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsSetPropertiesTargetsItemPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: NetsSetPropertiesTargetsItemPersistentScope;
}

interface NetsSetPropertiesTargetsItemPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface NetsSheetOverviewParams {
    sheet?: string;
}

interface NetsUpdatePairParams {
    dry_run?: boolean;
    expected_revision: number;
    name: string;
    negative: string;
    pair: string;
    positive: string;
    reviewed?: boolean;
}

interface ParameterListParams {
    scope: "project" | "sheet";
    sheet?: string;
}

interface ParameterResolveParams {
    sheet?: string;
    text: string;
}

interface ParameterSetParams {
    expected_revision: number;
    name: string;
    rename?: string;
    scope: "project" | "sheet";
    sheet?: string;
    value?: string | null;
}

interface PartGroupsCreateParams {
    expected_revision: number;
    name: string;
}

interface PartGroupsRemoveParams {
    expected_revision: number;
    group: string;
}

interface PartGroupsUpdateParams {
    expected_revision: number;
    group: string;
    name: string;
}

interface PartInstancesInspectGroupsParams {
    part_instance?: string;
}

interface PartInstancesSetGroupsParams {
    expected_revision: number;
    groups: string[];
    part_instance: string;
}

interface PartInstancesSetPinFunctionParams {
    dry_run?: boolean;
    expected_revision: number;
    function: string | null;
    target: PartInstancesSetPinFunctionTarget;
}

interface PartInstancesSetPinFunctionTarget {
    part: string;
    terminal: string;
}

interface PartSetFieldsEditsItem {
    component: string;
    fields?: Record<string, PartSetFieldsEditsItemFieldsValue | null>;
    footprint?: PartSetFieldsEditsItemFootprint;
    reference?: string;
    value?: string;
}

interface PartSetFieldsEditsItemFieldsValue {
    name: string;
    value: string;
}

interface PartSetFieldsEditsItemFootprint {
    definition: string;
    definition_revision: number;
    library: string;
    mapping: Record<string, string | string[]>;
    unconnected_pads?: string[];
}

interface PartSetFieldsParams {
    dry_run?: boolean;
    edits: PartSetFieldsEditsItem[];
    expected_revision: number;
}

interface PartSetSelectionManufacturer {
    id: string;
    library: string;
    revision: number;
}

interface PartSetSelectionParams {
    component: string;
    expected_revision: number;
    manufacturer?: PartSetSelectionManufacturer | null;
    manufacturer_digest?: string;
    package?: string | null;
    requirements?: Record<string, PartSetSelectionRequirementsValueOneOf | PartSetSelectionRequirementsValueRange | PartSetSelectionRequirementsValueVariant1>;
}

interface PartSetSelectionRequirementsValueOneOf {
    operator: "one_of";
    values: PartSetSelectionRequirementsValueOneOfValuesItem[];
}

interface PartSetSelectionRequirementsValueOneOfValuesItem {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface PartSetSelectionRequirementsValueRange {
    maximum: PartSetSelectionRequirementsValueRangeMaximum;
    minimum: PartSetSelectionRequirementsValueRangeMinimum;
    operator: "range";
}

interface PartSetSelectionRequirementsValueRangeMaximum {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface PartSetSelectionRequirementsValueRangeMinimum {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface PartSetSelectionRequirementsValueVariant1 {
    operator: "at_least" | "at_most" | "exact";
    value: PartSetSelectionRequirementsValueVariant1Value;
}

interface PartSetSelectionRequirementsValueVariant1Value {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface PcbAddDrawingParams {
    board?: string;
    closed: boolean;
    expected_revision: number;
    filled?: boolean;
    layer: string;
    points: PcbAddDrawingPointsItem[];
    stroke_nm?: number;
    text?: PcbAddDrawingText;
}

interface PcbAddDrawingPointsItem {
    x_nm: number;
    y_nm: number;
}

interface PcbAddDrawingText {
    content: string;
    height_nm: number;
    horizontal: "end" | "middle" | "start";
    mirrored: boolean;
    rotation_mdeg: number;
    vertical: "bottom" | "middle" | "top";
    width_nm: number;
}

interface PcbAddRelationParams {
    board?: string;
    expected_revision: number;
    relation: PcbAddRelationRelation;
}

interface PcbAddRelationRelation {
    kind: "align_h" | "align_v" | "aligned" | "gap" | "horizontal" | "point_edge" | "vertical";
    label?: PcbAddRelationRelationLabel | null;
    refs: (PcbAddRelationRelationRefsItemBoardOrigin | PcbAddRelationRelationRefsItemCourtyardEdge | PcbAddRelationRelationRefsItemFpOrigin | PcbAddRelationRelationRefsItemPadCenter | PcbAddRelationRelationRefsItemPadCorner | PcbAddRelationRelationRefsItemPadEdge)[];
    suppressed?: boolean;
}

interface PcbAddRelationRelationLabel {
    x_nm: number;
    y_nm: number;
}

interface PcbAddRelationRelationRefsItemBoardOrigin {
    tag: "board.origin";
}

interface PcbAddRelationRelationRefsItemCourtyardEdge {
    def: PcbAddRelationRelationRefsItemCourtyardEdgeDefGenericThroughHole2 | PcbAddRelationRelationRefsItemCourtyardEdgeDefVariant1;
    fp: number;
    rect: number;
    side: "bottom" | "left" | "right" | "top";
    tag: "courtyard.edge";
}

interface PcbAddRelationRelationRefsItemCourtyardEdgeDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbAddRelationRelationRefsItemCourtyardEdgeDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbAddRelationRelationRefsItemFpOrigin {
    def: PcbAddRelationRelationRefsItemFpOriginDefGenericThroughHole2 | PcbAddRelationRelationRefsItemFpOriginDefVariant1;
    fp: number;
    tag: "fp.origin";
}

interface PcbAddRelationRelationRefsItemFpOriginDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbAddRelationRelationRefsItemFpOriginDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbAddRelationRelationRefsItemPadCenter {
    def: PcbAddRelationRelationRefsItemPadCenterDefGenericThroughHole2 | PcbAddRelationRelationRefsItemPadCenterDefVariant1;
    fp: number;
    pad: string;
    tag: "pad.center";
}

interface PcbAddRelationRelationRefsItemPadCenterDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbAddRelationRelationRefsItemPadCenterDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbAddRelationRelationRefsItemPadCorner {
    corner: "ll" | "lr" | "ul" | "ur";
    def: PcbAddRelationRelationRefsItemPadCornerDefGenericThroughHole2 | PcbAddRelationRelationRefsItemPadCornerDefVariant1;
    fp: number;
    pad: string;
    tag: "pad.corner";
}

interface PcbAddRelationRelationRefsItemPadCornerDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbAddRelationRelationRefsItemPadCornerDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbAddRelationRelationRefsItemPadEdge {
    def: PcbAddRelationRelationRefsItemPadEdgeDefGenericThroughHole2 | PcbAddRelationRelationRefsItemPadEdgeDefVariant1;
    fp: number;
    pad: string;
    side: "bottom" | "left" | "right" | "top";
    tag: "pad.edge";
}

interface PcbAddRelationRelationRefsItemPadEdgeDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbAddRelationRelationRefsItemPadEdgeDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbAddTracksLayerChangesItem {
    at: number;
    layer: string;
}

interface PcbAddTracksParams {
    board?: string;
    expected_revision: number;
    layer: string;
    layer_changes?: PcbAddTracksLayerChangesItem[];
    merge_same_net?: boolean;
    points: PcbAddTracksPointsItem[];
    replacements?: PcbAddTracksReplacementsItem[];
    via_diameter_nm?: number;
    via_drill_nm?: number;
    via_moves?: PcbAddTracksViaMovesItem[];
    width_nm?: number;
}

interface PcbAddTracksPointsItem {
    x_nm: number;
    y_nm: number;
}

interface PcbAddTracksReplacementsItem {
    points: PcbAddTracksReplacementsItemPointsItem[];
    track: string;
}

interface PcbAddTracksReplacementsItemPointsItem {
    x_nm: number;
    y_nm: number;
}

interface PcbAddTracksViaMovesItem {
    at: PcbAddTracksViaMovesItemAt;
    via: string;
}

interface PcbAddTracksViaMovesItemAt {
    x_nm: number;
    y_nm: number;
}

interface PcbAddViaAt {
    x_nm: number;
    y_nm: number;
}

interface PcbAddViaParams {
    at: PcbAddViaAt;
    board?: string;
    expected_revision: number;
    target?: PcbAddViaTargetDerived | PcbAddViaTargetPersistent;
    via_diameter_nm?: number;
    via_drill_nm?: number;
}

interface PcbAddViaTargetDerived {
    anchor: PcbAddViaTargetDerivedAnchor;
    kind: "derived";
}

interface PcbAddViaTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: PcbAddViaTargetDerivedAnchorScope;
    terminal: string;
}

interface PcbAddViaTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbAddViaTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: PcbAddViaTargetPersistentScope;
}

interface PcbAddViaTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbAddZoneHolesItemItem {
    x_nm: number;
    y_nm: number;
}

interface PcbAddZoneOptions {
    clearance_nm?: number;
    connection: "none" | "solid" | "thermal";
    min_island_area_nm2: number;
    priority: number;
    remove_unconnected_islands?: boolean;
    spoke_width_nm: number;
    thermal_gap_nm: number;
}

interface PcbAddZoneParams {
    board?: string;
    expected_revision: number;
    holes?: PcbAddZoneHolesItemItem[][];
    layer: string;
    net?: string;
    options?: PcbAddZoneOptions;
    points: PcbAddZonePointsItem[];
    target?: PcbAddZoneTargetDerived | PcbAddZoneTargetPersistent;
}

interface PcbAddZonePointsItem {
    x_nm: number;
    y_nm: number;
}

interface PcbAddZoneTargetDerived {
    anchor: PcbAddZoneTargetDerivedAnchor;
    kind: "derived";
}

interface PcbAddZoneTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: PcbAddZoneTargetDerivedAnchorScope;
    terminal: string;
}

interface PcbAddZoneTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbAddZoneTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: PcbAddZoneTargetPersistentScope;
}

interface PcbAddZoneTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbAdoptAssemblyProfileParams {
    acceptance: string;
    board: string;
    expected_revision: number;
    profile: string;
    revision: number | null;
}

interface PcbAlignFootprintsParams {
    board?: string;
    dry_run?: boolean;
    expected_revision: number;
    footprints: string[];
    mode: "bottom" | "center_x" | "center_y" | "distribute_x" | "distribute_y" | "left" | "right" | "top";
    pitch_nm?: number;
    reference_footprint?: string;
}

interface PcbAnalyzeTrackCapacityCurrent {
    unit: "A";
    value: string;
}

interface PcbAnalyzeTrackCapacityParams {
    board?: string;
    current: PcbAnalyzeTrackCapacityCurrent;
    target: PcbAnalyzeTrackCapacityTargetDerived | PcbAnalyzeTrackCapacityTargetPersistent;
    temperature_rise: PcbAnalyzeTrackCapacityTemperatureRise;
}

interface PcbAnalyzeTrackCapacityTargetDerived {
    anchor: PcbAnalyzeTrackCapacityTargetDerivedAnchor;
    kind: "derived";
}

interface PcbAnalyzeTrackCapacityTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: PcbAnalyzeTrackCapacityTargetDerivedAnchorScope;
    terminal: string;
}

interface PcbAnalyzeTrackCapacityTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbAnalyzeTrackCapacityTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: PcbAnalyzeTrackCapacityTargetPersistentScope;
}

interface PcbAnalyzeTrackCapacityTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbAnalyzeTrackCapacityTemperatureRise {
    unit: "K";
    value: string;
}

interface PcbAnalyzeVoltageDropLoadsItem {
    current: PcbAnalyzeVoltageDropLoadsItemCurrent;
    target: PcbAnalyzeVoltageDropLoadsItemTarget;
}

interface PcbAnalyzeVoltageDropLoadsItemCurrent {
    unit: "A";
    value: string;
}

interface PcbAnalyzeVoltageDropLoadsItemTarget {
    footprint: string;
    pad: string;
}

interface PcbAnalyzeVoltageDropMaxDrop {
    unit: "V";
    value: string;
}

interface PcbAnalyzeVoltageDropParams {
    board?: string;
    loads: PcbAnalyzeVoltageDropLoadsItem[];
    max_drop?: PcbAnalyzeVoltageDropMaxDrop;
    source: PcbAnalyzeVoltageDropSource;
    target: PcbAnalyzeVoltageDropTargetDerived | PcbAnalyzeVoltageDropTargetPersistent;
    temperature_rise: PcbAnalyzeVoltageDropTemperatureRise;
}

interface PcbAnalyzeVoltageDropSource {
    footprint: string;
    pad: string;
}

interface PcbAnalyzeVoltageDropTargetDerived {
    anchor: PcbAnalyzeVoltageDropTargetDerivedAnchor;
    kind: "derived";
}

interface PcbAnalyzeVoltageDropTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: PcbAnalyzeVoltageDropTargetDerivedAnchorScope;
    terminal: string;
}

interface PcbAnalyzeVoltageDropTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbAnalyzeVoltageDropTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: PcbAnalyzeVoltageDropTargetPersistentScope;
}

interface PcbAnalyzeVoltageDropTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbAnalyzeVoltageDropTemperatureRise {
    unit: "K";
    value: string;
}

interface PcbApplyFootprintRevisionParams {
    acceptance: string;
    board: string;
    expected_revision: number;
    mapping: Record<string, string | string[]>;
    part_instance: string;
    unconnected_pads?: string[];
}

interface PcbApplyRelationPreviewParams {
    accept_loss: string[];
    confirm_remaps: string[];
    expected_revision: number;
    token: string;
}

interface PcbApplyUpdateParams {
    accept_loss?: string[];
    board?: string;
    confirm_remaps?: string[];
    expected_revision: number;
    plan_token: string;
}

interface PcbAssignFootprintParams {
    board?: string;
    component: string;
    definition: string;
    definition_revision: number;
    expected_revision: number;
    library: string;
    mapping: Record<string, string | string[]>;
    unconnected_pads?: string[];
}

interface PcbCancelBoardSetupPreviewParams {
    board?: string;
    plan_token: string;
}

interface PcbCancelRelationPreviewParams {
    token: string;
}

interface PcbCancelUpdateParams {
    plan_token: string;
}

interface PcbCheckAssemblyParams {
    board?: string;
}

interface PcbCheckDesignParams {
    board?: string;
    clearance_nm?: number;
    edge_clearance_nm?: number;
    hole_to_copper_nm?: number;
    hole_to_hole_nm?: number;
    max_via_diameter_nm?: number;
    max_via_drill_nm?: number;
    min_annular_ring_nm?: number;
    min_track_width_nm?: number;
    min_via_diameter_nm?: number;
    min_via_drill_nm?: number;
}

interface PcbCopyItems {
    drawings?: string[];
    footprints?: string[];
    tracks?: string[];
    vias?: string[];
    zones?: string[];
}

interface PcbCopyParams {
    board?: string;
    expected_revision: number;
    items: PcbCopyItems;
}

interface PcbCreateBoardParams {
    expected_revision: number;
    name?: string;
    setup?: PcbCreateBoardSetup;
    silkscreen?: PcbCreateBoardSilkscreen;
}

interface PcbCreateBoardSetup {
    layers: PcbCreateBoardSetupLayersItem[];
    materials?: PcbCreateBoardSetupMaterialsItem[];
    stackup: PcbCreateBoardSetupStackup;
}

interface PcbCreateBoardSetupLayersItem {
    id: string;
    name: string;
    purpose: "adhesive" | "copper" | "courtyard" | "fabrication" | "mask" | "mechanical" | "outline" | "paste" | "silkscreen" | "user";
    side?: "back" | "front";
}

interface PcbCreateBoardSetupMaterialsItem {
    cte?: PcbCreateBoardSetupMaterialsItemCteItem[];
    cti?: (PcbCreateBoardSetupMaterialsItemCtiItemWithCtiV | PcbCreateBoardSetupMaterialsItemCtiItemWithMaterialGroup)[];
    dielectric?: (PcbCreateBoardSetupMaterialsItemDielectricItemWithDfMillionths | PcbCreateBoardSetupMaterialsItemDielectricItemWithDkMillionths)[];
    dielectric_strength?: PcbCreateBoardSetupMaterialsItemDielectricStrengthItem[];
    family?: string;
    id: string;
    manufacturer?: string;
    name: string;
    product?: string;
    revision: number;
    source?: PcbCreateBoardSetupMaterialsItemSource;
    tg?: PcbCreateBoardSetupMaterialsItemTgItem[];
    thermal_conductivity?: PcbCreateBoardSetupMaterialsItemThermalConductivityItem[];
}

/** Dependent required: `from_milli_c` requires `to_milli_c`; `to_milli_c` requires `from_milli_c`. */
interface PcbCreateBoardSetupMaterialsItemCteItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    cte_ppb_per_k: number;
    from_milli_c?: number;
    method?: string;
    region?: "above_tg" | "below_tg";
    source: PcbCreateBoardSetupMaterialsItemCteItemSource;
    to_milli_c?: number;
}

interface PcbCreateBoardSetupMaterialsItemCteItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbCreateBoardSetupMaterialsItemCtiItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbCreateBoardSetupMaterialsItemCtiItemWithCtiV {
    basis: "maximum" | "measured" | "minimum" | "typical";
    cti_v: number;
    material_group?: "I" | "II" | "IIIa" | "IIIb";
    method?: string;
    source: PcbCreateBoardSetupMaterialsItemCtiItemSource;
}

interface PcbCreateBoardSetupMaterialsItemCtiItemWithMaterialGroup {
    basis: "maximum" | "measured" | "minimum" | "typical";
    cti_v?: number;
    material_group: "I" | "II" | "IIIa" | "IIIb";
    method?: string;
    source: PcbCreateBoardSetupMaterialsItemCtiItemSource;
}

interface PcbCreateBoardSetupMaterialsItemDielectricItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbCreateBoardSetupMaterialsItemDielectricItemWithDfMillionths {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    df_millionths: number;
    dk_millionths?: number;
    frequency_hz?: number;
    glass_construction?: string;
    method?: string;
    resin_content_ppm?: number;
    source: PcbCreateBoardSetupMaterialsItemDielectricItemSource;
    specimen_thickness_nm?: number;
    temperature_milli_c?: number;
    value_kind?: "design" | "test";
}

interface PcbCreateBoardSetupMaterialsItemDielectricItemWithDkMillionths {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    df_millionths?: number;
    dk_millionths: number;
    frequency_hz?: number;
    glass_construction?: string;
    method?: string;
    resin_content_ppm?: number;
    source: PcbCreateBoardSetupMaterialsItemDielectricItemSource;
    specimen_thickness_nm?: number;
    temperature_milli_c?: number;
    value_kind?: "design" | "test";
}

interface PcbCreateBoardSetupMaterialsItemDielectricStrengthItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    breakdown_v: number;
    method?: string;
    source: PcbCreateBoardSetupMaterialsItemDielectricStrengthItemSource;
    specimen_thickness_nm: number;
}

interface PcbCreateBoardSetupMaterialsItemDielectricStrengthItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbCreateBoardSetupMaterialsItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbCreateBoardSetupMaterialsItemTgItem {
    basis: "maximum" | "measured" | "minimum" | "typical";
    method: "dma" | "dsc" | "tma";
    source: PcbCreateBoardSetupMaterialsItemTgItemSource;
    temperature_milli_c: number;
    test_standard?: string;
}

interface PcbCreateBoardSetupMaterialsItemTgItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbCreateBoardSetupMaterialsItemThermalConductivityItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    conductivity_mw_per_m_k: number;
    method?: string;
    source: PcbCreateBoardSetupMaterialsItemThermalConductivityItemSource;
    temperature_milli_c?: number;
}

interface PcbCreateBoardSetupMaterialsItemThermalConductivityItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbCreateBoardSetupStackup {
    declared_minimum_thickness_nm?: number;
    finished_thickness_nm?: number;
    finished_thickness_tolerance_nm?: number;
    id: string;
    layer_groups?: PcbCreateBoardSetupStackupLayerGroupsItem[];
    strata: (PcbCreateBoardSetupStackupStrataItemCopper | PcbCreateBoardSetupStackupStrataItemDielectric)[];
}

interface PcbCreateBoardSetupStackupLayerGroupsItem {
    id: string;
    layers: string[];
    name: string;
}

interface PcbCreateBoardSetupStackupStrataItemCopper {
    base_copper?: PcbCreateBoardSetupStackupStrataItemCopperBaseCopper;
    kind: "copper";
    layer: string;
    role?: "mixed" | "plane" | "signal";
    thickness_basis?: "minimum" | "nominal";
    thickness_nm?: number;
    thickness_tolerance_nm?: number;
}

interface PcbCreateBoardSetupStackupStrataItemCopperBaseCopper {
    thickness_nm?: number;
    weight_milli_oz?: number;
}

interface PcbCreateBoardSetupStackupStrataItemDielectric {
    construction?: PcbCreateBoardSetupStackupStrataItemDielectricConstructionCore | PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepreg;
    id: string;
    kind: "dielectric";
    material?: string;
    thickness_nm?: number;
    thickness_tolerance_nm?: number;
}

interface PcbCreateBoardSetupStackupStrataItemDielectricConstructionCore {
    glass_construction?: string;
    kind: "core";
    material?: PcbCreateBoardSetupStackupStrataItemDielectricConstructionCoreMaterial;
}

interface PcbCreateBoardSetupStackupStrataItemDielectricConstructionCoreMaterial {
    id: string;
    revision: number;
}

interface PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepreg {
    kind: "prepreg";
    plies: PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepregPliesItem[];
}

interface PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepregPliesItem {
    glass_style?: string;
    id: string;
    material?: PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial;
    nominal_thickness_nm?: number;
    resin_content_ppm?: number;
}

interface PcbCreateBoardSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial {
    id: string;
    revision: number;
}

interface PcbCreateBoardSilkscreen {
    pad_clearance_nm: number;
    stroke_width_nm: number;
    text_height_nm: number;
}

interface PcbCutItems {
    drawings?: string[];
    footprints?: string[];
    tracks?: string[];
    vias?: string[];
    zones?: string[];
}

interface PcbCutParams {
    board?: string;
    expected_revision: number;
    items: PcbCutItems;
}

interface PcbDeleteDrawingParams {
    board?: string;
    drawing: string;
    expected_revision: number;
}

interface PcbDeleteFootprintsParams {
    board?: string;
    expected_revision: number;
    footprints: string[];
}

interface PcbDeleteItemsItems {
    drawings?: string[];
    footprints?: string[];
    tracks?: string[];
    vias?: string[];
    zones?: string[];
}

interface PcbDeleteItemsParams {
    board?: string;
    expected_revision: number;
    items: PcbDeleteItemsItems;
}

interface PcbDeleteRelationsParams {
    board?: string;
    expected_revision: number;
    ids: string[];
}

interface PcbDeleteTracksParams {
    board?: string;
    expected_revision: number;
    tracks?: string[];
    vias?: string[];
}

interface PcbDeleteZonesParams {
    board?: string;
    expected_revision: number;
    zones: string[];
}

interface PcbEditRelationEdit {
    label?: PcbEditRelationEditLabel | null;
    repick?: PcbEditRelationEditRepick;
    suppressed?: boolean;
}

interface PcbEditRelationEditLabel {
    x_nm: number;
    y_nm: number;
}

interface PcbEditRelationEditRepick {
    kind: "align_h" | "align_v" | "aligned" | "gap" | "horizontal" | "point_edge" | "vertical";
    label?: PcbEditRelationEditRepickLabel | null;
    refs: (PcbEditRelationEditRepickRefsItemBoardOrigin | PcbEditRelationEditRepickRefsItemCourtyardEdge | PcbEditRelationEditRepickRefsItemFpOrigin | PcbEditRelationEditRepickRefsItemPadCenter | PcbEditRelationEditRepickRefsItemPadCorner | PcbEditRelationEditRepickRefsItemPadEdge)[];
    suppressed?: boolean;
}

interface PcbEditRelationEditRepickLabel {
    x_nm: number;
    y_nm: number;
}

interface PcbEditRelationEditRepickRefsItemBoardOrigin {
    tag: "board.origin";
}

interface PcbEditRelationEditRepickRefsItemCourtyardEdge {
    def: PcbEditRelationEditRepickRefsItemCourtyardEdgeDefGenericThroughHole2 | PcbEditRelationEditRepickRefsItemCourtyardEdgeDefVariant1;
    fp: number;
    rect: number;
    side: "bottom" | "left" | "right" | "top";
    tag: "courtyard.edge";
}

interface PcbEditRelationEditRepickRefsItemCourtyardEdgeDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbEditRelationEditRepickRefsItemCourtyardEdgeDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbEditRelationEditRepickRefsItemFpOrigin {
    def: PcbEditRelationEditRepickRefsItemFpOriginDefGenericThroughHole2 | PcbEditRelationEditRepickRefsItemFpOriginDefVariant1;
    fp: number;
    tag: "fp.origin";
}

interface PcbEditRelationEditRepickRefsItemFpOriginDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbEditRelationEditRepickRefsItemFpOriginDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbEditRelationEditRepickRefsItemPadCenter {
    def: PcbEditRelationEditRepickRefsItemPadCenterDefGenericThroughHole2 | PcbEditRelationEditRepickRefsItemPadCenterDefVariant1;
    fp: number;
    pad: string;
    tag: "pad.center";
}

interface PcbEditRelationEditRepickRefsItemPadCenterDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbEditRelationEditRepickRefsItemPadCenterDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbEditRelationEditRepickRefsItemPadCorner {
    corner: "ll" | "lr" | "ul" | "ur";
    def: PcbEditRelationEditRepickRefsItemPadCornerDefGenericThroughHole2 | PcbEditRelationEditRepickRefsItemPadCornerDefVariant1;
    fp: number;
    pad: string;
    tag: "pad.corner";
}

interface PcbEditRelationEditRepickRefsItemPadCornerDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbEditRelationEditRepickRefsItemPadCornerDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbEditRelationEditRepickRefsItemPadEdge {
    def: PcbEditRelationEditRepickRefsItemPadEdgeDefGenericThroughHole2 | PcbEditRelationEditRepickRefsItemPadEdgeDefVariant1;
    fp: number;
    pad: string;
    side: "bottom" | "left" | "right" | "top";
    tag: "pad.edge";
}

interface PcbEditRelationEditRepickRefsItemPadEdgeDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbEditRelationEditRepickRefsItemPadEdgeDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbEditRelationParams {
    board?: string;
    edit: PcbEditRelationEdit;
    expected_revision: number;
    id: string;
}

interface PcbEditTeardropsEdits {
    add: PcbEditTeardropsEditsAddItem[];
    remove: string[];
}

interface PcbEditTeardropsEditsAddItem {
    id: string;
    parameters: PcbEditTeardropsEditsAddItemParameters;
    track: string;
    via: string;
}

interface PcbEditTeardropsEditsAddItemParameters {
    length: PcbEditTeardropsEditsAddItemParametersLengthNanometres | PcbEditTeardropsEditsAddItemParametersLengthPercent;
    max_length_nm?: number | null;
    max_width_nm?: number | null;
    width_pct: number;
}

interface PcbEditTeardropsEditsAddItemParametersLengthNanometres {
    nanometres: number;
}

interface PcbEditTeardropsEditsAddItemParametersLengthPercent {
    percent: number;
}

interface PcbEditTeardropsParams {
    board: string;
    dry_run?: boolean;
    edits: PcbEditTeardropsEdits;
    expected_revision: number;
}

interface PcbExportAssemblyParams {
    board?: string;
    variant?: string | null;
}

interface PcbExportFabricationConfigurationAssemblyProfile {
    profile: string;
    revision: number;
}

interface PcbExportFabricationConfigurationGerberLayers {
    assembly_layers?: boolean;
    assembly_profile?: PcbExportFabricationConfigurationAssemblyProfile;
    board: string;
    drill: boolean;
    file_stem: string;
    gerber_layers: string[];
    name: string;
    origin?: PcbExportFabricationConfigurationOriginBoardZero | PcbExportFabricationConfigurationOriginOutlineLowerLeft | PcbExportFabricationConfigurationOriginPoint;
    units: "in" | "mm";
}

interface PcbExportFabricationConfigurationOriginBoardZero {
    kind: "board_zero";
}

interface PcbExportFabricationConfigurationOriginOutlineLowerLeft {
    kind: "outline_lower_left";
}

interface PcbExportFabricationConfigurationOriginPoint {
    kind: "point";
    x_nm: number;
    y_nm: number;
}

interface PcbExportFabricationConfigurationWithDrillTrue {
    assembly_layers?: boolean;
    assembly_profile?: PcbExportFabricationConfigurationAssemblyProfile;
    board: string;
    drill: true;
    file_stem: string;
    gerber_layers: string[];
    name: string;
    origin?: PcbExportFabricationConfigurationOriginBoardZero | PcbExportFabricationConfigurationOriginOutlineLowerLeft | PcbExportFabricationConfigurationOriginPoint;
    units: "in" | "mm";
}

interface PcbExportFabricationParams {
    board?: string;
    configuration?: PcbExportFabricationConfigurationGerberLayers | PcbExportFabricationConfigurationWithDrillTrue | null;
}

interface PcbExportNetlistParams {
    board?: string;
    dry_run?: boolean;
}

interface PcbFeatureCatalogParams {
    board?: string;
    fp?: string;
}

interface PcbInitializeBoardSetupParams {
    board?: string;
    copper_layers: number;
    expected_revision: number;
    resolve_existing_footprints?: boolean;
    setup?: PcbInitializeBoardSetupSetup;
    silkscreen?: PcbInitializeBoardSetupSilkscreen;
}

interface PcbInitializeBoardSetupSetup {
    layers: PcbInitializeBoardSetupSetupLayersItem[];
    materials?: PcbInitializeBoardSetupSetupMaterialsItem[];
    stackup: PcbInitializeBoardSetupSetupStackup;
}

interface PcbInitializeBoardSetupSetupLayersItem {
    id: string;
    name: string;
    purpose: "adhesive" | "copper" | "courtyard" | "fabrication" | "mask" | "mechanical" | "outline" | "paste" | "silkscreen" | "user";
    side?: "back" | "front";
}

interface PcbInitializeBoardSetupSetupMaterialsItem {
    cte?: PcbInitializeBoardSetupSetupMaterialsItemCteItem[];
    cti?: (PcbInitializeBoardSetupSetupMaterialsItemCtiItemWithCtiV | PcbInitializeBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup)[];
    dielectric?: (PcbInitializeBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths | PcbInitializeBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths)[];
    dielectric_strength?: PcbInitializeBoardSetupSetupMaterialsItemDielectricStrengthItem[];
    family?: string;
    id: string;
    manufacturer?: string;
    name: string;
    product?: string;
    revision: number;
    source?: PcbInitializeBoardSetupSetupMaterialsItemSource;
    tg?: PcbInitializeBoardSetupSetupMaterialsItemTgItem[];
    thermal_conductivity?: PcbInitializeBoardSetupSetupMaterialsItemThermalConductivityItem[];
}

/** Dependent required: `from_milli_c` requires `to_milli_c`; `to_milli_c` requires `from_milli_c`. */
interface PcbInitializeBoardSetupSetupMaterialsItemCteItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    cte_ppb_per_k: number;
    from_milli_c?: number;
    method?: string;
    region?: "above_tg" | "below_tg";
    source: PcbInitializeBoardSetupSetupMaterialsItemCteItemSource;
    to_milli_c?: number;
}

interface PcbInitializeBoardSetupSetupMaterialsItemCteItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbInitializeBoardSetupSetupMaterialsItemCtiItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbInitializeBoardSetupSetupMaterialsItemCtiItemWithCtiV {
    basis: "maximum" | "measured" | "minimum" | "typical";
    cti_v: number;
    material_group?: "I" | "II" | "IIIa" | "IIIb";
    method?: string;
    source: PcbInitializeBoardSetupSetupMaterialsItemCtiItemSource;
}

interface PcbInitializeBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup {
    basis: "maximum" | "measured" | "minimum" | "typical";
    cti_v?: number;
    material_group: "I" | "II" | "IIIa" | "IIIb";
    method?: string;
    source: PcbInitializeBoardSetupSetupMaterialsItemCtiItemSource;
}

interface PcbInitializeBoardSetupSetupMaterialsItemDielectricItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbInitializeBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    df_millionths: number;
    dk_millionths?: number;
    frequency_hz?: number;
    glass_construction?: string;
    method?: string;
    resin_content_ppm?: number;
    source: PcbInitializeBoardSetupSetupMaterialsItemDielectricItemSource;
    specimen_thickness_nm?: number;
    temperature_milli_c?: number;
    value_kind?: "design" | "test";
}

interface PcbInitializeBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    df_millionths?: number;
    dk_millionths: number;
    frequency_hz?: number;
    glass_construction?: string;
    method?: string;
    resin_content_ppm?: number;
    source: PcbInitializeBoardSetupSetupMaterialsItemDielectricItemSource;
    specimen_thickness_nm?: number;
    temperature_milli_c?: number;
    value_kind?: "design" | "test";
}

interface PcbInitializeBoardSetupSetupMaterialsItemDielectricStrengthItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    breakdown_v: number;
    method?: string;
    source: PcbInitializeBoardSetupSetupMaterialsItemDielectricStrengthItemSource;
    specimen_thickness_nm: number;
}

interface PcbInitializeBoardSetupSetupMaterialsItemDielectricStrengthItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbInitializeBoardSetupSetupMaterialsItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbInitializeBoardSetupSetupMaterialsItemTgItem {
    basis: "maximum" | "measured" | "minimum" | "typical";
    method: "dma" | "dsc" | "tma";
    source: PcbInitializeBoardSetupSetupMaterialsItemTgItemSource;
    temperature_milli_c: number;
    test_standard?: string;
}

interface PcbInitializeBoardSetupSetupMaterialsItemTgItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbInitializeBoardSetupSetupMaterialsItemThermalConductivityItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    conductivity_mw_per_m_k: number;
    method?: string;
    source: PcbInitializeBoardSetupSetupMaterialsItemThermalConductivityItemSource;
    temperature_milli_c?: number;
}

interface PcbInitializeBoardSetupSetupMaterialsItemThermalConductivityItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbInitializeBoardSetupSetupStackup {
    declared_minimum_thickness_nm?: number;
    finished_thickness_nm?: number;
    finished_thickness_tolerance_nm?: number;
    id: string;
    layer_groups?: PcbInitializeBoardSetupSetupStackupLayerGroupsItem[];
    strata: (PcbInitializeBoardSetupSetupStackupStrataItemCopper | PcbInitializeBoardSetupSetupStackupStrataItemDielectric)[];
}

interface PcbInitializeBoardSetupSetupStackupLayerGroupsItem {
    id: string;
    layers: string[];
    name: string;
}

interface PcbInitializeBoardSetupSetupStackupStrataItemCopper {
    base_copper?: PcbInitializeBoardSetupSetupStackupStrataItemCopperBaseCopper;
    kind: "copper";
    layer: string;
    role?: "mixed" | "plane" | "signal";
    thickness_basis?: "minimum" | "nominal";
    thickness_nm?: number;
    thickness_tolerance_nm?: number;
}

interface PcbInitializeBoardSetupSetupStackupStrataItemCopperBaseCopper {
    thickness_nm?: number;
    weight_milli_oz?: number;
}

interface PcbInitializeBoardSetupSetupStackupStrataItemDielectric {
    construction?: PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionCore | PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg;
    id: string;
    kind: "dielectric";
    material?: string;
    thickness_nm?: number;
    thickness_tolerance_nm?: number;
}

interface PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionCore {
    glass_construction?: string;
    kind: "core";
    material?: PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial;
}

interface PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial {
    id: string;
    revision: number;
}

interface PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg {
    kind: "prepreg";
    plies: PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem[];
}

interface PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem {
    glass_style?: string;
    id: string;
    material?: PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial;
    nominal_thickness_nm?: number;
    resin_content_ppm?: number;
}

interface PcbInitializeBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial {
    id: string;
    revision: number;
}

interface PcbInitializeBoardSetupSilkscreen {
    pad_clearance_nm: number;
    stroke_width_nm: number;
    text_height_nm: number;
}

interface PcbInitializeUpdateBaselineParams {
    board?: string;
    expected_revision: number;
}

interface PcbInspectLayerGroupsParams {
    board?: string;
}

interface PcbInspectRegionBounds {
    max: PcbInspectRegionBoundsMax;
    min: PcbInspectRegionBoundsMin;
}

interface PcbInspectRegionBoundsMax {
    x_nm: number;
    y_nm: number;
}

interface PcbInspectRegionBoundsMin {
    x_nm: number;
    y_nm: number;
}

interface PcbInspectRegionParams {
    board?: string;
    bounds: PcbInspectRegionBounds;
    expected_revision?: number;
    kinds?: ("arcs" | "footprints" | "pads" | "tracks" | "vias" | "zones")[];
    layer?: string;
    limit?: number;
    max_bytes?: number;
    offset?: number;
}

interface PcbInspectZoneFillParams {
    board?: string;
    geometry?: boolean;
    max_points?: number;
    region?: PcbInspectZoneFillRegion;
    zones?: string[];
}

interface PcbInspectZoneFillRegion {
    max_x_nm: number;
    max_y_nm: number;
    min_x_nm: number;
    min_y_nm: number;
}

interface PcbMeasureRoutesFrom {
    footprint: string;
    pad: string;
}

interface PcbMeasureRoutesParams {
    board?: string;
    from?: PcbMeasureRoutesFrom;
    target: PcbMeasureRoutesTargetDerived | PcbMeasureRoutesTargetPersistent;
    to?: PcbMeasureRoutesTo;
}

interface PcbMeasureRoutesTargetDerived {
    anchor: PcbMeasureRoutesTargetDerivedAnchor;
    kind: "derived";
}

interface PcbMeasureRoutesTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: PcbMeasureRoutesTargetDerivedAnchorScope;
    terminal: string;
}

interface PcbMeasureRoutesTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbMeasureRoutesTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: PcbMeasureRoutesTargetPersistentScope;
}

interface PcbMeasureRoutesTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbMeasureRoutesTo {
    footprint: string;
    pad: string;
}

interface PcbMergeTracksParams {
    board: string;
    dry_run?: boolean;
    expected_revision: number;
    tracks: string[];
}

interface PcbMoveItemsItems {
    drawings?: string[];
    footprints?: string[];
    tracks?: string[];
    vias?: string[];
    zones?: string[];
}

interface PcbMoveItemsParams {
    board?: string;
    dx_nm: number;
    dy_nm: number;
    expected_revision: number;
    items: PcbMoveItemsItems;
    preserve_contacts?: boolean;
}

interface PcbMoveTracksParams {
    board?: string;
    dx_nm: number;
    dy_nm: number;
    expected_revision: number;
    tracks?: string[];
    vias?: string[];
}

interface PcbPasteParams {
    board?: string;
    expected_revision: number;
    layers?: Record<string, string>;
    net_name_suffix?: string;
    references?: "preserve" | "renumber";
    reuse_components?: boolean;
    rotation?: 0 | 90 | 180 | 270;
    schematic_targets?: Record<string, PcbPasteSchematicTargetsValue>;
    text: string;
    x_nm: number;
    y_nm: number;
}

interface PcbPasteSchematicTargetsValue {
    at: PcbPasteSchematicTargetsValueAt;
    sheet: string;
}

interface PcbPasteSchematicTargetsValueAt {
    x_nm: number;
    y_nm: number;
}

interface PcbPlaceAssignedFootprintParams {
    board?: string;
    component: string;
    expected_revision: number;
    x_nm: number;
    y_nm: number;
}

interface PcbPlaceAssignedFootprintsParams {
    board?: string;
    components: string[];
    expected_revision: number;
    rotation?: 0 | 90 | 180 | 270;
    x_nm: number;
    y_nm: number;
}

interface PcbPlaceFootprintParams {
    board?: string;
    definition: "capacitor-0402" | "capacitor-0603" | "generic-through-hole-2" | "header-1x02-254" | "header-1x03-254" | "header-1x04-254" | "header-1x06-254" | "header-1x08-254" | "header-2x03-254" | "led-0402" | "resistor-0402" | "resistor-0603" | "resistor-0805" | "resistor-1206" | "sod123" | "soic8" | "sot23" | "sot323" | "sot563";
    expected_revision: number;
    mapping?: Record<string, string | string[]>;
    pin_1_pad?: 1 | 2;
    sheet?: string;
    symbol: string;
    x_nm: number;
    y_nm: number;
}

interface PcbPlaceNearPadParams {
    anchor_footprint: string;
    anchor_pad: string;
    board?: string;
    direction?: "above" | "auto" | "below" | "left" | "right";
    expected_revision: number;
    footprint: string;
    gap_nm?: number;
    rotation?: number;
    side?: "back" | "front";
}

interface PcbPlacementReportParams {
    board?: string;
    footprints?: string[];
    /** @default 20 */
    limit?: number;
}

interface PcbPlanRouteFixedItemSegment {
    end: PcbPlanRouteFixedItemSegmentEnd;
    kind: "segment";
    layer: string;
    start: PcbPlanRouteFixedItemSegmentStart;
    width_nm: number;
}

interface PcbPlanRouteFixedItemSegmentEnd {
    x_nm: number;
    y_nm: number;
}

interface PcbPlanRouteFixedItemSegmentStart {
    x_nm: number;
    y_nm: number;
}

interface PcbPlanRouteFixedItemVia {
    at: PcbPlanRouteFixedItemViaAt;
    diameter_nm: number;
    kind: "via";
}

interface PcbPlanRouteFixedItemViaAt {
    x_nm: number;
    y_nm: number;
}

interface PcbPlanRouteFrom {
    x_nm: number;
    y_nm: number;
}

interface PcbPlanRouteParams {
    board?: string;
    budget?: number;
    expected_revision?: number;
    fixed?: (PcbPlanRouteFixedItemSegment | PcbPlanRouteFixedItemVia)[];
    flipped?: boolean;
    from: PcbPlanRouteFrom;
    layer: string;
    merge_same_net?: boolean;
    mode?: "highlight" | "shove" | "shove_vias" | "walkaround";
    posture?: "diagonal" | "orthogonal";
    previous?: PcbPlanRoutePreviousItem[];
    to: PcbPlanRouteTo;
    width_nm?: number;
}

interface PcbPlanRoutePreviousItem {
    x_nm: number;
    y_nm: number;
}

interface PcbPlanRouteTo {
    x_nm: number;
    y_nm: number;
}

interface PcbPrepareCoordinatePasteParams {
    closed: boolean;
    expected_revision: number;
    invert_y?: boolean;
    text: string;
    units: "mil" | "mm";
}

interface PcbPreviewAssemblyProfileParams {
    board: string;
    expected_revision: number;
    profile: string;
    revision: number | null;
}

interface PcbPreviewBoardSetupParams {
    board?: string;
    expected_revision: number;
    resolve_existing_footprints?: boolean;
    setup: PcbPreviewBoardSetupSetup;
    silkscreen?: PcbPreviewBoardSetupSilkscreen;
}

interface PcbPreviewBoardSetupSetup {
    layers: PcbPreviewBoardSetupSetupLayersItem[];
    materials?: PcbPreviewBoardSetupSetupMaterialsItem[];
    stackup: PcbPreviewBoardSetupSetupStackup;
}

interface PcbPreviewBoardSetupSetupLayersItem {
    id: string;
    name: string;
    purpose: "adhesive" | "copper" | "courtyard" | "fabrication" | "mask" | "mechanical" | "outline" | "paste" | "silkscreen" | "user";
    side?: "back" | "front";
}

interface PcbPreviewBoardSetupSetupMaterialsItem {
    cte?: PcbPreviewBoardSetupSetupMaterialsItemCteItem[];
    cti?: (PcbPreviewBoardSetupSetupMaterialsItemCtiItemWithCtiV | PcbPreviewBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup)[];
    dielectric?: (PcbPreviewBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths | PcbPreviewBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths)[];
    dielectric_strength?: PcbPreviewBoardSetupSetupMaterialsItemDielectricStrengthItem[];
    family?: string;
    id: string;
    manufacturer?: string;
    name: string;
    product?: string;
    revision: number;
    source?: PcbPreviewBoardSetupSetupMaterialsItemSource;
    tg?: PcbPreviewBoardSetupSetupMaterialsItemTgItem[];
    thermal_conductivity?: PcbPreviewBoardSetupSetupMaterialsItemThermalConductivityItem[];
}

/** Dependent required: `from_milli_c` requires `to_milli_c`; `to_milli_c` requires `from_milli_c`. */
interface PcbPreviewBoardSetupSetupMaterialsItemCteItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    cte_ppb_per_k: number;
    from_milli_c?: number;
    method?: string;
    region?: "above_tg" | "below_tg";
    source: PcbPreviewBoardSetupSetupMaterialsItemCteItemSource;
    to_milli_c?: number;
}

interface PcbPreviewBoardSetupSetupMaterialsItemCteItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbPreviewBoardSetupSetupMaterialsItemCtiItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbPreviewBoardSetupSetupMaterialsItemCtiItemWithCtiV {
    basis: "maximum" | "measured" | "minimum" | "typical";
    cti_v: number;
    material_group?: "I" | "II" | "IIIa" | "IIIb";
    method?: string;
    source: PcbPreviewBoardSetupSetupMaterialsItemCtiItemSource;
}

interface PcbPreviewBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup {
    basis: "maximum" | "measured" | "minimum" | "typical";
    cti_v?: number;
    material_group: "I" | "II" | "IIIa" | "IIIb";
    method?: string;
    source: PcbPreviewBoardSetupSetupMaterialsItemCtiItemSource;
}

interface PcbPreviewBoardSetupSetupMaterialsItemDielectricItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbPreviewBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    df_millionths: number;
    dk_millionths?: number;
    frequency_hz?: number;
    glass_construction?: string;
    method?: string;
    resin_content_ppm?: number;
    source: PcbPreviewBoardSetupSetupMaterialsItemDielectricItemSource;
    specimen_thickness_nm?: number;
    temperature_milli_c?: number;
    value_kind?: "design" | "test";
}

interface PcbPreviewBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    df_millionths?: number;
    dk_millionths: number;
    frequency_hz?: number;
    glass_construction?: string;
    method?: string;
    resin_content_ppm?: number;
    source: PcbPreviewBoardSetupSetupMaterialsItemDielectricItemSource;
    specimen_thickness_nm?: number;
    temperature_milli_c?: number;
    value_kind?: "design" | "test";
}

interface PcbPreviewBoardSetupSetupMaterialsItemDielectricStrengthItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    breakdown_v: number;
    method?: string;
    source: PcbPreviewBoardSetupSetupMaterialsItemDielectricStrengthItemSource;
    specimen_thickness_nm: number;
}

interface PcbPreviewBoardSetupSetupMaterialsItemDielectricStrengthItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbPreviewBoardSetupSetupMaterialsItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbPreviewBoardSetupSetupMaterialsItemTgItem {
    basis: "maximum" | "measured" | "minimum" | "typical";
    method: "dma" | "dsc" | "tma";
    source: PcbPreviewBoardSetupSetupMaterialsItemTgItemSource;
    temperature_milli_c: number;
    test_standard?: string;
}

interface PcbPreviewBoardSetupSetupMaterialsItemTgItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbPreviewBoardSetupSetupMaterialsItemThermalConductivityItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    conductivity_mw_per_m_k: number;
    method?: string;
    source: PcbPreviewBoardSetupSetupMaterialsItemThermalConductivityItemSource;
    temperature_milli_c?: number;
}

interface PcbPreviewBoardSetupSetupMaterialsItemThermalConductivityItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbPreviewBoardSetupSetupStackup {
    declared_minimum_thickness_nm?: number;
    finished_thickness_nm?: number;
    finished_thickness_tolerance_nm?: number;
    id: string;
    layer_groups?: PcbPreviewBoardSetupSetupStackupLayerGroupsItem[];
    strata: (PcbPreviewBoardSetupSetupStackupStrataItemCopper | PcbPreviewBoardSetupSetupStackupStrataItemDielectric)[];
}

interface PcbPreviewBoardSetupSetupStackupLayerGroupsItem {
    id: string;
    layers: string[];
    name: string;
}

interface PcbPreviewBoardSetupSetupStackupStrataItemCopper {
    base_copper?: PcbPreviewBoardSetupSetupStackupStrataItemCopperBaseCopper;
    kind: "copper";
    layer: string;
    role?: "mixed" | "plane" | "signal";
    thickness_basis?: "minimum" | "nominal";
    thickness_nm?: number;
    thickness_tolerance_nm?: number;
}

interface PcbPreviewBoardSetupSetupStackupStrataItemCopperBaseCopper {
    thickness_nm?: number;
    weight_milli_oz?: number;
}

interface PcbPreviewBoardSetupSetupStackupStrataItemDielectric {
    construction?: PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionCore | PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg;
    id: string;
    kind: "dielectric";
    material?: string;
    thickness_nm?: number;
    thickness_tolerance_nm?: number;
}

interface PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionCore {
    glass_construction?: string;
    kind: "core";
    material?: PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial;
}

interface PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial {
    id: string;
    revision: number;
}

interface PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg {
    kind: "prepreg";
    plies: PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem[];
}

interface PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem {
    glass_style?: string;
    id: string;
    material?: PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial;
    nominal_thickness_nm?: number;
    resin_content_ppm?: number;
}

interface PcbPreviewBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial {
    id: string;
    revision: number;
}

interface PcbPreviewBoardSetupSilkscreen {
    pad_clearance_nm: number;
    stroke_width_nm: number;
    text_height_nm: number;
}

interface PcbPreviewRelationIntentPartSetSelection {
    command: "part.set_selection";
    params: PcbPreviewRelationIntentPartSetSelectionParams;
}

interface PcbPreviewRelationIntentPartSetSelectionParams {
    component: string;
    manufacturer?: PcbPreviewRelationIntentPartSetSelectionParamsManufacturer | null;
    manufacturer_digest?: string;
    package?: string | null;
    requirements?: Record<string, PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueOneOf | PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRange | PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueVariant1>;
}

interface PcbPreviewRelationIntentPartSetSelectionParamsManufacturer {
    id: string;
    library: string;
    revision: number;
}

interface PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueOneOf {
    operator: "one_of";
    values: PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueOneOfValuesItem[];
}

interface PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueOneOfValuesItem {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRange {
    maximum: PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRangeMaximum;
    minimum: PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRangeMinimum;
    operator: "range";
}

interface PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRangeMaximum {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueRangeMinimum {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueVariant1 {
    operator: "at_least" | "at_most" | "exact";
    value: PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueVariant1Value;
}

interface PcbPreviewRelationIntentPartSetSelectionParamsRequirementsValueVariant1Value {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface PcbPreviewRelationIntentPcbAddDrawing {
    command: "pcb.add_drawing";
    params: PcbPreviewRelationIntentPcbAddDrawingParams;
}

interface PcbPreviewRelationIntentPcbAddDrawingParams {
    board?: string;
    closed: boolean;
    filled?: boolean;
    layer: string;
    points: PcbPreviewRelationIntentPcbAddDrawingParamsPointsItem[];
    stroke_nm?: number;
    text?: PcbPreviewRelationIntentPcbAddDrawingParamsText;
}

interface PcbPreviewRelationIntentPcbAddDrawingParamsPointsItem {
    x_nm: number;
    y_nm: number;
}

interface PcbPreviewRelationIntentPcbAddDrawingParamsText {
    content: string;
    height_nm: number;
    horizontal: "end" | "middle" | "start";
    mirrored: boolean;
    rotation_mdeg: number;
    vertical: "bottom" | "middle" | "top";
    width_nm: number;
}

interface PcbPreviewRelationIntentPcbAlignFootprints {
    command: "pcb.align_footprints";
    params: PcbPreviewRelationIntentPcbAlignFootprintsParams;
}

interface PcbPreviewRelationIntentPcbAlignFootprintsParams {
    board?: string;
    footprints: string[];
    mode: "bottom" | "center_x" | "center_y" | "distribute_x" | "distribute_y" | "left" | "right" | "top";
    pitch_nm?: number;
    reference_footprint?: string;
}

interface PcbPreviewRelationIntentPcbAssignFootprint {
    command: "pcb.assign_footprint";
    params: PcbPreviewRelationIntentPcbAssignFootprintParams;
}

interface PcbPreviewRelationIntentPcbAssignFootprintParams {
    board?: string;
    component: string;
    definition: string;
    definition_revision: number;
    library: string;
    mapping: Record<string, string | string[]>;
    unconnected_pads?: string[];
}

interface PcbPreviewRelationIntentPcbCut {
    command: "pcb.cut";
    params: PcbPreviewRelationIntentPcbCutParams;
}

interface PcbPreviewRelationIntentPcbCutParams {
    board?: string;
    items: PcbPreviewRelationIntentPcbCutParamsItems;
}

interface PcbPreviewRelationIntentPcbCutParamsItems {
    drawings?: string[];
    footprints?: string[];
    tracks?: string[];
    vias?: string[];
    zones?: string[];
}

interface PcbPreviewRelationIntentPcbDeleteDrawing {
    command: "pcb.delete_drawing";
    params: PcbPreviewRelationIntentPcbDeleteDrawingParams;
}

interface PcbPreviewRelationIntentPcbDeleteDrawingParams {
    board?: string;
    drawing: string;
}

interface PcbPreviewRelationIntentPcbDeleteFootprints {
    command: "pcb.delete_footprints";
    params: PcbPreviewRelationIntentPcbDeleteFootprintsParams;
}

interface PcbPreviewRelationIntentPcbDeleteFootprintsParams {
    board?: string;
    footprints: string[];
}

interface PcbPreviewRelationIntentPcbDeleteItems {
    command: "pcb.delete_items";
    params: PcbPreviewRelationIntentPcbDeleteItemsParams;
}

interface PcbPreviewRelationIntentPcbDeleteItemsParams {
    board?: string;
    items: PcbPreviewRelationIntentPcbDeleteItemsParamsItems;
}

interface PcbPreviewRelationIntentPcbDeleteItemsParamsItems {
    drawings?: string[];
    footprints?: string[];
    tracks?: string[];
    vias?: string[];
    zones?: string[];
}

interface PcbPreviewRelationIntentPcbMoveItems {
    command: "pcb.move_items";
    params: PcbPreviewRelationIntentPcbMoveItemsParams;
}

interface PcbPreviewRelationIntentPcbMoveItemsParams {
    board?: string;
    dx_nm: number;
    dy_nm: number;
    items: PcbPreviewRelationIntentPcbMoveItemsParamsItems;
    preserve_contacts?: boolean;
}

interface PcbPreviewRelationIntentPcbMoveItemsParamsItems {
    drawings?: string[];
    footprints?: string[];
    tracks?: string[];
    vias?: string[];
    zones?: string[];
}

interface PcbPreviewRelationIntentPcbSetDrawing {
    command: "pcb.set_drawing";
    params: PcbPreviewRelationIntentPcbSetDrawingParams;
}

interface PcbPreviewRelationIntentPcbSetDrawingParams {
    board?: string;
    closed: boolean;
    drawing: string;
    filled?: boolean;
    points: PcbPreviewRelationIntentPcbSetDrawingParamsPointsItem[];
    stroke_nm?: number;
    text?: PcbPreviewRelationIntentPcbSetDrawingParamsText;
}

interface PcbPreviewRelationIntentPcbSetDrawingParamsPointsItem {
    x_nm: number;
    y_nm: number;
}

interface PcbPreviewRelationIntentPcbSetDrawingParamsText {
    content: string;
    height_nm: number;
    horizontal: "end" | "middle" | "start";
    mirrored: boolean;
    rotation_mdeg: number;
    vertical: "bottom" | "middle" | "top";
    width_nm: number;
}

interface PcbPreviewRelationIntentPcbSetFootprintTransform {
    command: "pcb.set_footprint_transform";
    params: PcbPreviewRelationIntentPcbSetFootprintTransformParams;
}

interface PcbPreviewRelationIntentPcbSetFootprintTransformParams {
    board?: string;
    footprint: string;
    rotation: number;
    side?: "back" | "front";
    x_nm: number;
    y_nm: number;
}

interface PcbPreviewRelationIntentPcbSetPadProperties {
    command: "pcb.set_pad_properties";
    params: PcbPreviewRelationIntentPcbSetPadPropertiesParams;
}

interface PcbPreviewRelationIntentPcbSetPadPropertiesParams {
    board?: string;
    footprint: string;
    pad: string;
    properties: Record<string, unknown> | null;
}

interface PcbPreviewRelationIntentPcbSetPlacementOrigin {
    command: "pcb.set_placement_origin";
    params: PcbPreviewRelationIntentPcbSetPlacementOriginParams;
}

interface PcbPreviewRelationIntentPcbSetPlacementOriginParams {
    board: string;
    origin: PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginBoardZero | PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginOutlineLowerLeft | PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginPoint | null;
}

interface PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginBoardZero {
    kind: "board_zero";
}

interface PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginOutlineLowerLeft {
    kind: "outline_lower_left";
}

interface PcbPreviewRelationIntentPcbSetPlacementOriginParamsOriginPoint {
    kind: "point";
    x_nm: number;
    y_nm: number;
}

interface PcbPreviewRelationIntentSchematicCut {
    command: "schematic.cut";
    params: PcbPreviewRelationIntentSchematicCutParams;
}

interface PcbPreviewRelationIntentSchematicCutParams {
    items: PcbPreviewRelationIntentSchematicCutParamsItems;
    objects?: string[];
    sheet?: string;
}

interface PcbPreviewRelationIntentSchematicCutParamsItems {
    net_labels?: string[];
    no_connects?: (PcbPreviewRelationIntentSchematicCutParamsItemsNoConnectsItemJunction | PcbPreviewRelationIntentSchematicCutParamsItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface PcbPreviewRelationIntentSchematicCutParamsItemsNoConnectsItemJunction {
    junction: string;
}

interface PcbPreviewRelationIntentSchematicCutParamsItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface PcbPreviewRelationIntentSchematicDeleteItems {
    command: "schematic.delete_items";
    params: PcbPreviewRelationIntentSchematicDeleteItemsParams;
}

interface PcbPreviewRelationIntentSchematicDeleteItemsParams {
    items: PcbPreviewRelationIntentSchematicDeleteItemsParamsItems;
    sheet?: string;
}

interface PcbPreviewRelationIntentSchematicDeleteItemsParamsItems {
    net_labels?: string[];
    no_connects?: (PcbPreviewRelationIntentSchematicDeleteItemsParamsItemsNoConnectsItemJunction | PcbPreviewRelationIntentSchematicDeleteItemsParamsItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface PcbPreviewRelationIntentSchematicDeleteItemsParamsItemsNoConnectsItemJunction {
    junction: string;
}

interface PcbPreviewRelationIntentSchematicDeleteItemsParamsItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface PcbPreviewRelationIntentSchematicDeleteSymbol {
    command: "schematic.delete_symbol";
    params: PcbPreviewRelationIntentSchematicDeleteSymbolParams;
}

interface PcbPreviewRelationIntentSchematicDeleteSymbolParams {
    sheet?: string;
    symbol: string;
}

interface PcbPreviewRelationIntentSheetDelete {
    command: "sheet.delete";
    params: PcbPreviewRelationIntentSheetDeleteParams;
}

interface PcbPreviewRelationIntentSheetDeleteParams {
    sheet: string;
}

interface PcbPreviewRelationParams {
    expected_revision: number;
    intent: PcbPreviewRelationIntentPartSetSelection | PcbPreviewRelationIntentPcbAddDrawing | PcbPreviewRelationIntentPcbAlignFootprints | PcbPreviewRelationIntentPcbAssignFootprint | PcbPreviewRelationIntentPcbCut | PcbPreviewRelationIntentPcbDeleteDrawing | PcbPreviewRelationIntentPcbDeleteFootprints | PcbPreviewRelationIntentPcbDeleteItems | PcbPreviewRelationIntentPcbMoveItems | PcbPreviewRelationIntentPcbSetDrawing | PcbPreviewRelationIntentPcbSetFootprintTransform | PcbPreviewRelationIntentPcbSetPadProperties | PcbPreviewRelationIntentPcbSetPlacementOrigin | PcbPreviewRelationIntentSchematicCut | PcbPreviewRelationIntentSchematicDeleteItems | PcbPreviewRelationIntentSchematicDeleteSymbol | PcbPreviewRelationIntentSheetDelete;
    remap_choices?: PcbPreviewRelationRemapChoicesItem[];
}

interface PcbPreviewRelationRemapChoicesItem {
    choice: PcbPreviewRelationRemapChoicesItemChoiceCorrespond | PcbPreviewRelationRemapChoicesItemChoiceKeepLost | PcbPreviewRelationRemapChoicesItemChoiceRepick;
    pick: 0 | 1;
    relation: string;
}

interface PcbPreviewRelationRemapChoicesItemChoiceCorrespond {
    kind: "correspond";
}

interface PcbPreviewRelationRemapChoicesItemChoiceKeepLost {
    kind: "keep_lost";
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepick {
    kind: "repick";
    reference: PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceBoardOrigin | PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdge | PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOrigin | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenter | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCorner | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdge;
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceBoardOrigin {
    tag: "board.origin";
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdge {
    def: PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefGenericThroughHole2 | PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefVariant1;
    fp: number;
    rect: number;
    side: "bottom" | "left" | "right" | "top";
    tag: "courtyard.edge";
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOrigin {
    def: PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOriginDefGenericThroughHole2 | PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOriginDefVariant1;
    fp: number;
    tag: "fp.origin";
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOriginDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferenceFpOriginDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenter {
    def: PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenterDefGenericThroughHole2 | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenterDefVariant1;
    fp: number;
    pad: string;
    tag: "pad.center";
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenterDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCenterDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCorner {
    corner: "ll" | "lr" | "ul" | "ur";
    def: PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCornerDefGenericThroughHole2 | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCornerDefVariant1;
    fp: number;
    pad: string;
    tag: "pad.corner";
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCornerDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadCornerDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdge {
    def: PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdgeDefGenericThroughHole2 | PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdgeDefVariant1;
    fp: number;
    pad: string;
    side: "bottom" | "left" | "right" | "top";
    tag: "pad.edge";
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdgeDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbPreviewRelationRemapChoicesItemChoiceRepickReferencePadEdgeDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbPreviewUpdateParams {
    board?: string;
    expected_revision: number;
    remap_choices?: PcbPreviewUpdateRemapChoicesItem[];
}

interface PcbPreviewUpdateRemapChoicesItem {
    choice: PcbPreviewUpdateRemapChoicesItemChoiceCorrespond | PcbPreviewUpdateRemapChoicesItemChoiceKeepLost | PcbPreviewUpdateRemapChoicesItemChoiceRepick;
    pick: 0 | 1;
    relation: string;
}

interface PcbPreviewUpdateRemapChoicesItemChoiceCorrespond {
    kind: "correspond";
}

interface PcbPreviewUpdateRemapChoicesItemChoiceKeepLost {
    kind: "keep_lost";
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepick {
    kind: "repick";
    reference: PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceBoardOrigin | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdge | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOrigin | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenter | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCorner | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdge;
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceBoardOrigin {
    tag: "board.origin";
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdge {
    def: PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefGenericThroughHole2 | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefVariant1;
    fp: number;
    rect: number;
    side: "bottom" | "left" | "right" | "top";
    tag: "courtyard.edge";
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceCourtyardEdgeDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOrigin {
    def: PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOriginDefGenericThroughHole2 | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOriginDefVariant1;
    fp: number;
    tag: "fp.origin";
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOriginDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferenceFpOriginDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenter {
    def: PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenterDefGenericThroughHole2 | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenterDefVariant1;
    fp: number;
    pad: string;
    tag: "pad.center";
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenterDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCenterDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCorner {
    corner: "ll" | "lr" | "ul" | "ur";
    def: PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCornerDefGenericThroughHole2 | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCornerDefVariant1;
    fp: number;
    pad: string;
    tag: "pad.corner";
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCornerDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadCornerDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdge {
    def: PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdgeDefGenericThroughHole2 | PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdgeDefVariant1;
    fp: number;
    pad: string;
    side: "bottom" | "left" | "right" | "top";
    tag: "pad.edge";
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdgeDefGenericThroughHole2 {
    id: "generic-through-hole-2";
    revision: 1;
}

interface PcbPreviewUpdateRemapChoicesItemChoiceRepickReferencePadEdgeDefVariant1 {
    id: string;
    library: string;
    revision: number;
}

interface PcbRefillZonesParams {
    board?: string;
}

interface PcbRelationsParams {
    board?: string;
}

interface PcbReshapeTracksParams {
    allow_clearance_violations?: boolean;
    allow_copper_collisions?: boolean;
    board?: string;
    expected_revision: number;
    mode?: "highlight" | "shove" | "shove_vias" | "walkaround";
    tracks: PcbReshapeTracksTracksItem[];
}

interface PcbReshapeTracksTracksItem {
    bends?: PcbReshapeTracksTracksItemBendsItem[];
    end: PcbReshapeTracksTracksItemEnd;
    start: PcbReshapeTracksTracksItemStart;
    track: string;
}

interface PcbReshapeTracksTracksItemBendsItem {
    x_nm: number;
    y_nm: number;
}

interface PcbReshapeTracksTracksItemEnd {
    x_nm: number;
    y_nm: number;
}

interface PcbReshapeTracksTracksItemStart {
    x_nm: number;
    y_nm: number;
}

interface PcbRouteQualityReportParams {
    board?: string;
    limit?: number;
    region?: PcbRouteQualityReportRegion;
    target?: PcbRouteQualityReportTargetDerived | PcbRouteQualityReportTargetPersistent;
}

interface PcbRouteQualityReportRegion {
    max_x_nm: number;
    max_y_nm: number;
    min_x_nm: number;
    min_y_nm: number;
}

interface PcbRouteQualityReportTargetDerived {
    anchor: PcbRouteQualityReportTargetDerivedAnchor;
    kind: "derived";
}

interface PcbRouteQualityReportTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: PcbRouteQualityReportTargetDerivedAnchorScope;
    terminal: string;
}

interface PcbRouteQualityReportTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbRouteQualityReportTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: PcbRouteQualityReportTargetPersistentScope;
}

interface PcbRouteQualityReportTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbRouteRulesAt {
    x_nm: number;
    y_nm: number;
}

interface PcbRouteRulesParams {
    at: PcbRouteRulesAt;
    board?: string;
    layer?: string;
}

interface PcbSetArcTracksArcsItem {
    center: PcbSetArcTracksArcsItemCenter;
    connected_to_pad?: unknown;
    direction: "clockwise" | "counterclockwise";
    end: PcbSetArcTracksArcsItemEnd;
    geometry_error?: unknown;
    id: string;
    layer: string;
    net?: unknown;
    net_id?: unknown;
    net_status?: unknown;
    start: PcbSetArcTracksArcsItemStart;
    width_nm: number;
}

interface PcbSetArcTracksArcsItemCenter {
    x_nm: number;
    y_nm: number;
}

interface PcbSetArcTracksArcsItemEnd {
    x_nm: number;
    y_nm: number;
}

interface PcbSetArcTracksArcsItemStart {
    x_nm: number;
    y_nm: number;
}

interface PcbSetArcTracksParams {
    arcs: PcbSetArcTracksArcsItem[];
    board: string;
    dry_run?: boolean;
    expected_revision: number;
}

interface PcbSetAssemblyProfileContent {
    bottom_side?: "viewed_from_bottom" | "viewed_from_top";
    corrections?: (PcbSetAssemblyProfileContentCorrectionsItemWithCentroid | PcbSetAssemblyProfileContentCorrectionsItemWithRotation)[];
    name: string;
    provenance: PcbSetAssemblyProfileContentProvenanceAuthored | PcbSetAssemblyProfileContentProvenanceImported;
    revision: number;
    vendor?: string;
}

interface PcbSetAssemblyProfileContentCorrectionsItemCentroid {
    x_nm: number;
    y_nm: number;
}

interface PcbSetAssemblyProfileContentCorrectionsItemWithCentroid {
    centroid: PcbSetAssemblyProfileContentCorrectionsItemCentroid;
    definition: string;
    library: string;
    rotation?: number;
}

interface PcbSetAssemblyProfileContentCorrectionsItemWithRotation {
    centroid?: PcbSetAssemblyProfileContentCorrectionsItemCentroid;
    definition: string;
    library: string;
    rotation: number;
}

interface PcbSetAssemblyProfileContentProvenanceAuthored {
    kind: "authored";
}

interface PcbSetAssemblyProfileContentProvenanceImported {
    kind: "imported";
    source: string;
}

interface PcbSetAssemblyProfileParams {
    content: PcbSetAssemblyProfileContent | null;
    expected_revision: number;
    profile?: string;
}

interface PcbSetBoardSetupParams {
    board?: string;
    expected_revision: number;
    plan_token?: string;
    resolve_existing_footprints?: boolean;
    setup: PcbSetBoardSetupSetup;
    silkscreen?: PcbSetBoardSetupSilkscreen;
}

interface PcbSetBoardSetupSetup {
    layers: PcbSetBoardSetupSetupLayersItem[];
    materials?: PcbSetBoardSetupSetupMaterialsItem[];
    stackup: PcbSetBoardSetupSetupStackup;
}

interface PcbSetBoardSetupSetupLayersItem {
    id: string;
    name: string;
    purpose: "adhesive" | "copper" | "courtyard" | "fabrication" | "mask" | "mechanical" | "outline" | "paste" | "silkscreen" | "user";
    side?: "back" | "front";
}

interface PcbSetBoardSetupSetupMaterialsItem {
    cte?: PcbSetBoardSetupSetupMaterialsItemCteItem[];
    cti?: (PcbSetBoardSetupSetupMaterialsItemCtiItemWithCtiV | PcbSetBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup)[];
    dielectric?: (PcbSetBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths | PcbSetBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths)[];
    dielectric_strength?: PcbSetBoardSetupSetupMaterialsItemDielectricStrengthItem[];
    family?: string;
    id: string;
    manufacturer?: string;
    name: string;
    product?: string;
    revision: number;
    source?: PcbSetBoardSetupSetupMaterialsItemSource;
    tg?: PcbSetBoardSetupSetupMaterialsItemTgItem[];
    thermal_conductivity?: PcbSetBoardSetupSetupMaterialsItemThermalConductivityItem[];
}

/** Dependent required: `from_milli_c` requires `to_milli_c`; `to_milli_c` requires `from_milli_c`. */
interface PcbSetBoardSetupSetupMaterialsItemCteItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    cte_ppb_per_k: number;
    from_milli_c?: number;
    method?: string;
    region?: "above_tg" | "below_tg";
    source: PcbSetBoardSetupSetupMaterialsItemCteItemSource;
    to_milli_c?: number;
}

interface PcbSetBoardSetupSetupMaterialsItemCteItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbSetBoardSetupSetupMaterialsItemCtiItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbSetBoardSetupSetupMaterialsItemCtiItemWithCtiV {
    basis: "maximum" | "measured" | "minimum" | "typical";
    cti_v: number;
    material_group?: "I" | "II" | "IIIa" | "IIIb";
    method?: string;
    source: PcbSetBoardSetupSetupMaterialsItemCtiItemSource;
}

interface PcbSetBoardSetupSetupMaterialsItemCtiItemWithMaterialGroup {
    basis: "maximum" | "measured" | "minimum" | "typical";
    cti_v?: number;
    material_group: "I" | "II" | "IIIa" | "IIIb";
    method?: string;
    source: PcbSetBoardSetupSetupMaterialsItemCtiItemSource;
}

interface PcbSetBoardSetupSetupMaterialsItemDielectricItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbSetBoardSetupSetupMaterialsItemDielectricItemWithDfMillionths {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    df_millionths: number;
    dk_millionths?: number;
    frequency_hz?: number;
    glass_construction?: string;
    method?: string;
    resin_content_ppm?: number;
    source: PcbSetBoardSetupSetupMaterialsItemDielectricItemSource;
    specimen_thickness_nm?: number;
    temperature_milli_c?: number;
    value_kind?: "design" | "test";
}

interface PcbSetBoardSetupSetupMaterialsItemDielectricItemWithDkMillionths {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    df_millionths?: number;
    dk_millionths: number;
    frequency_hz?: number;
    glass_construction?: string;
    method?: string;
    resin_content_ppm?: number;
    source: PcbSetBoardSetupSetupMaterialsItemDielectricItemSource;
    specimen_thickness_nm?: number;
    temperature_milli_c?: number;
    value_kind?: "design" | "test";
}

interface PcbSetBoardSetupSetupMaterialsItemDielectricStrengthItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    breakdown_v: number;
    method?: string;
    source: PcbSetBoardSetupSetupMaterialsItemDielectricStrengthItemSource;
    specimen_thickness_nm: number;
}

interface PcbSetBoardSetupSetupMaterialsItemDielectricStrengthItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbSetBoardSetupSetupMaterialsItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbSetBoardSetupSetupMaterialsItemTgItem {
    basis: "maximum" | "measured" | "minimum" | "typical";
    method: "dma" | "dsc" | "tma";
    source: PcbSetBoardSetupSetupMaterialsItemTgItemSource;
    temperature_milli_c: number;
    test_standard?: string;
}

interface PcbSetBoardSetupSetupMaterialsItemTgItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbSetBoardSetupSetupMaterialsItemThermalConductivityItem {
    axis?: "x" | "y" | "z";
    basis: "maximum" | "measured" | "minimum" | "typical";
    conductivity_mw_per_m_k: number;
    method?: string;
    source: PcbSetBoardSetupSetupMaterialsItemThermalConductivityItemSource;
    temperature_milli_c?: number;
}

interface PcbSetBoardSetupSetupMaterialsItemThermalConductivityItemSource {
    document: string;
    locator?: string;
    revision?: string;
}

interface PcbSetBoardSetupSetupStackup {
    declared_minimum_thickness_nm?: number;
    finished_thickness_nm?: number;
    finished_thickness_tolerance_nm?: number;
    id: string;
    layer_groups?: PcbSetBoardSetupSetupStackupLayerGroupsItem[];
    strata: (PcbSetBoardSetupSetupStackupStrataItemCopper | PcbSetBoardSetupSetupStackupStrataItemDielectric)[];
}

interface PcbSetBoardSetupSetupStackupLayerGroupsItem {
    id: string;
    layers: string[];
    name: string;
}

interface PcbSetBoardSetupSetupStackupStrataItemCopper {
    base_copper?: PcbSetBoardSetupSetupStackupStrataItemCopperBaseCopper;
    kind: "copper";
    layer: string;
    role?: "mixed" | "plane" | "signal";
    thickness_basis?: "minimum" | "nominal";
    thickness_nm?: number;
    thickness_tolerance_nm?: number;
}

interface PcbSetBoardSetupSetupStackupStrataItemCopperBaseCopper {
    thickness_nm?: number;
    weight_milli_oz?: number;
}

interface PcbSetBoardSetupSetupStackupStrataItemDielectric {
    construction?: PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionCore | PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg;
    id: string;
    kind: "dielectric";
    material?: string;
    thickness_nm?: number;
    thickness_tolerance_nm?: number;
}

interface PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionCore {
    glass_construction?: string;
    kind: "core";
    material?: PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial;
}

interface PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionCoreMaterial {
    id: string;
    revision: number;
}

interface PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepreg {
    kind: "prepreg";
    plies: PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem[];
}

interface PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItem {
    glass_style?: string;
    id: string;
    material?: PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial;
    nominal_thickness_nm?: number;
    resin_content_ppm?: number;
}

interface PcbSetBoardSetupSetupStackupStrataItemDielectricConstructionPrepregPliesItemMaterial {
    id: string;
    revision: number;
}

interface PcbSetBoardSetupSilkscreen {
    pad_clearance_nm: number;
    stroke_width_nm: number;
    text_height_nm: number;
}

interface PcbSetCopperLockedParams {
    board: string;
    expected_revision: number;
    locked: boolean;
    tracks?: string[];
    vias?: string[];
}

interface PcbSetDrawingParams {
    board?: string;
    closed: boolean;
    drawing: string;
    expected_revision: number;
    filled?: boolean;
    points: PcbSetDrawingPointsItem[];
    stroke_nm?: number;
    text?: PcbSetDrawingText;
}

interface PcbSetDrawingPointsItem {
    x_nm: number;
    y_nm: number;
}

interface PcbSetDrawingText {
    content: string;
    height_nm: number;
    horizontal: "end" | "middle" | "start";
    mirrored: boolean;
    rotation_mdeg: number;
    vertical: "bottom" | "middle" | "top";
    width_nm: number;
}

interface PcbSetFootprintReferenceOffsetOffset {
    x_nm: number;
    y_nm: number;
}

interface PcbSetFootprintReferenceOffsetParams {
    board?: string;
    expected_revision: number;
    footprint: string;
    offset: PcbSetFootprintReferenceOffsetOffset;
}

interface PcbSetFootprintReferenceTextAppearance {
    align?: "end" | "middle" | "start";
    font?: "pcbcraft-stroke-1" | "pcbcraft-technical-1";
    rotation?: number;
    size?: PcbSetFootprintReferenceTextAppearanceSize;
    text?: string;
    visible?: boolean;
}

interface PcbSetFootprintReferenceTextAppearanceSize {
    height_nm: number;
    stroke_width_nm: number;
}

interface PcbSetFootprintReferenceTextOffset {
    x_nm: number;
    y_nm: number;
}

interface PcbSetFootprintReferenceTextParams {
    appearance: PcbSetFootprintReferenceTextAppearance | null;
    board?: string;
    expected_revision: number;
    footprint: string;
    offset?: PcbSetFootprintReferenceTextOffset;
}

interface PcbSetFootprintTransformParams {
    board?: string;
    dry_run?: boolean;
    expected_revision: number;
    footprint: string;
    rotation: number;
    side?: "back" | "front";
    x_nm: number;
    y_nm: number;
}

interface PcbSetOutputRecipeContentAssemblyProfile {
    profile: string;
    revision: number;
}

interface PcbSetOutputRecipeContentGerberLayers {
    assembly_layers?: boolean;
    assembly_profile?: PcbSetOutputRecipeContentAssemblyProfile;
    board: string;
    drill: boolean;
    file_stem: string;
    gerber_layers: string[];
    name: string;
    origin?: PcbSetOutputRecipeContentOriginBoardZero | PcbSetOutputRecipeContentOriginOutlineLowerLeft | PcbSetOutputRecipeContentOriginPoint;
    units: "in" | "mm";
}

interface PcbSetOutputRecipeContentOriginBoardZero {
    kind: "board_zero";
}

interface PcbSetOutputRecipeContentOriginOutlineLowerLeft {
    kind: "outline_lower_left";
}

interface PcbSetOutputRecipeContentOriginPoint {
    kind: "point";
    x_nm: number;
    y_nm: number;
}

interface PcbSetOutputRecipeContentWithDrillTrue {
    assembly_layers?: boolean;
    assembly_profile?: PcbSetOutputRecipeContentAssemblyProfile;
    board: string;
    drill: true;
    file_stem: string;
    gerber_layers: string[];
    name: string;
    origin?: PcbSetOutputRecipeContentOriginBoardZero | PcbSetOutputRecipeContentOriginOutlineLowerLeft | PcbSetOutputRecipeContentOriginPoint;
    units: "in" | "mm";
}

interface PcbSetOutputRecipeParams {
    content: PcbSetOutputRecipeContentGerberLayers | PcbSetOutputRecipeContentWithDrillTrue | null;
    expected_revision: number;
    recipe: string;
}

interface PcbSetPadPropertiesParams {
    board?: string;
    expected_revision: number;
    footprint: string;
    pad: string;
    properties: Record<string, unknown> | null;
}

interface PcbSetPlacementOriginOriginBoardZero {
    kind: "board_zero";
}

interface PcbSetPlacementOriginOriginOutlineLowerLeft {
    kind: "outline_lower_left";
}

interface PcbSetPlacementOriginOriginPoint {
    kind: "point";
    x_nm: number;
    y_nm: number;
}

interface PcbSetPlacementOriginParams {
    board: string;
    expected_revision: number;
    origin: PcbSetPlacementOriginOriginBoardZero | PcbSetPlacementOriginOriginOutlineLowerLeft | PcbSetPlacementOriginOriginPoint | null;
}

interface PcbSetRulesHoleSpacing {
    hole_to_copper_nm?: number;
    hole_to_hole_nm?: number;
}

interface PcbSetRulesParams {
    board: string;
    expected_revision: number;
    hole_spacing?: PcbSetRulesHoleSpacing;
    rules: PcbSetRulesRules | null;
}

interface PcbSetRulesRules {
    clearance_nm: number;
    edge_clearance_nm: number;
    max_via_diameter_nm: number;
    max_via_drill_nm: number;
    min_annular_ring_nm: number;
    min_track_width_nm: number;
    min_via_diameter_nm: number;
    min_via_drill_nm: number;
    preferred_track_width_nm: number;
    preferred_via_diameter_nm: number;
    preferred_via_drill_nm: number;
}

interface PcbSetSilkscreenParams {
    board?: string;
    expected_revision: number;
    settings: PcbSetSilkscreenSettings;
}

interface PcbSetSilkscreenSettings {
    pad_clearance_nm: number;
    stroke_width_nm: number;
    text_height_nm: number;
}

interface PcbSetTestPointParams {
    board: string;
    expected_revision: number;
    purpose: "assembly" | "fabrication";
    sides: "both" | "bottom" | "top" | null;
    target: PcbSetTestPointTargetPad | PcbSetTestPointTargetVia;
}

interface PcbSetTestPointTargetPad {
    footprint: string;
    kind: "pad";
    pad: string;
}

interface PcbSetTestPointTargetVia {
    kind: "via";
    via: string;
}

interface PcbSetTrackWidthParams {
    board?: string;
    expected_revision: number;
    tracks: string[];
    width_nm: number;
}

interface PcbSetViaNetParams {
    automatic?: boolean;
    board?: string;
    expected_revision: number;
    target?: PcbSetViaNetTargetDerived | PcbSetViaNetTargetPersistent;
    vias: string[];
}

interface PcbSetViaNetTargetDerived {
    anchor: PcbSetViaNetTargetDerivedAnchor;
    kind: "derived";
}

interface PcbSetViaNetTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: PcbSetViaNetTargetDerivedAnchorScope;
    terminal: string;
}

interface PcbSetViaNetTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbSetViaNetTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: PcbSetViaNetTargetPersistentScope;
}

interface PcbSetViaNetTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbSetViaProtectionParams {
    board: string;
    board_default?: boolean;
    expected_revision: number;
    protection: "filled" | "filled_capped" | "open" | "plugged" | "tented" | "tented_bottom" | "tented_top" | null;
    vias?: string[];
}

interface PcbSetViaSizeParams {
    board?: string;
    expected_revision: number;
    via_diameter_nm: number;
    via_drill_nm: number;
    vias: string[];
}

interface PcbSetZoneHolesItemItem {
    x_nm: number;
    y_nm: number;
}

interface PcbSetZoneOptions {
    clearance_nm?: number;
    connection: "none" | "solid" | "thermal";
    min_island_area_nm2: number;
    priority: number;
    remove_unconnected_islands?: boolean;
    spoke_width_nm: number;
    thermal_gap_nm: number;
}

interface PcbSetZoneParams {
    board?: string;
    expected_revision: number;
    holes?: PcbSetZoneHolesItemItem[][];
    layer?: string;
    net?: string;
    options?: PcbSetZoneOptions;
    points?: PcbSetZonePointsItem[];
    target?: PcbSetZoneTargetDerived | PcbSetZoneTargetPersistent;
    zone: string;
}

interface PcbSetZonePointsItem {
    x_nm: number;
    y_nm: number;
}

interface PcbSetZoneTargetDerived {
    anchor: PcbSetZoneTargetDerivedAnchor;
    kind: "derived";
}

interface PcbSetZoneTargetDerivedAnchor {
    kind: "label" | "port" | "terminal";
    object: number;
    occurrence: string;
    project: string;
    scope: PcbSetZoneTargetDerivedAnchorScope;
    terminal: string;
}

interface PcbSetZoneTargetDerivedAnchorScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbSetZoneTargetPersistent {
    kind: "persistent";
    net: string;
    project: string;
    scope: PcbSetZoneTargetPersistentScope;
}

interface PcbSetZoneTargetPersistentScope {
    id: string;
    kind: "board" | "schematic";
}

interface PcbUnfillZonesParams {
    board?: string;
}

interface PcbUnrouteConnectionFrom {
    footprint: string;
    pad: string;
}

interface PcbUnrouteConnectionParams {
    board: string;
    dry_run?: boolean;
    expected_revision: number;
    from: PcbUnrouteConnectionFrom;
    to: PcbUnrouteConnectionTo;
}

interface PcbUnrouteConnectionTo {
    footprint: string;
    pad: string;
}

interface PcbVoltageDropContextParams {
    board: string;
    track: string;
}

interface ProjectAdoptLifecycleParams {
    assertion: string;
    assertion_revision: number;
    digest: string;
    dry_run?: boolean;
    expected_revision: number;
    library: string;
    policy?: ProjectAdoptLifecyclePolicy;
}

interface ProjectAdoptLifecyclePolicy {
    scheme: ProjectAdoptLifecyclePolicyScheme;
    states: ProjectAdoptLifecyclePolicyStatesItem[];
}

interface ProjectAdoptLifecyclePolicyScheme {
    id: string;
    library: string;
    revision: number;
}

interface ProjectAdoptLifecyclePolicyStatesItem {
    disposition: "deprecated" | "draft" | "obsolete" | "released";
    id: string;
    label: string;
}

interface ProjectBomParams {
    grouped?: boolean;
    variant?: string | null;
}

interface ProjectCompareNetlistParams {
    netlist: string;
}

interface ProjectCreateVariantParams {
    expected_revision: number;
    name: string;
    variant: string;
}

interface ProjectDeleteVariantParams {
    expected_revision: number;
    variant: string;
}

interface ProjectExportBomParams {
    format: "csv" | "html" | "tsv" | "xlsx";
    grouped?: boolean;
    variant?: string | null;
}

interface ProjectExportNetlistParams {
    dry_run?: boolean;
}

interface ProjectImportKicadSchematicParams {
    name?: string;
    text: string;
}

interface ProjectNewParams {
    create_board?: boolean;
    name?: string;
}

interface ProjectRenameParams {
    name: string;
}

interface ProjectRenameVariantParams {
    expected_revision: number;
    name: string;
    variant: string;
}

interface ProjectSetVariantPopulationParams {
    expected_revision: number;
    population: Record<string, boolean | null>;
    variant: string;
}

interface SchematicAddHierarchicalLabelParams {
    direction: "bidirectional" | "input" | "output" | "passive" | "tri_state";
    expected_revision: number;
    name: string;
    sheet?: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicAttachJunctionParams {
    /** @default true */
    auto_heal?: boolean;
    expected_revision: number;
    junction: string;
    sheet?: string;
    to: SchematicAttachJunctionToJunction | SchematicAttachJunctionToLabel | SchematicAttachJunctionToNetLabel | SchematicAttachJunctionToSheetPin | SchematicAttachJunctionToVariant1 | SchematicAttachJunctionToVariant3;
}

interface SchematicAttachJunctionToJunction {
    junction: string;
}

interface SchematicAttachJunctionToLabel {
    label: string;
}

interface SchematicAttachJunctionToNetLabel {
    net_label: string;
}

interface SchematicAttachJunctionToSheetPin {
    sheet_pin: string;
}

interface SchematicAttachJunctionToVariant1 {
    symbol: string;
    terminal: string;
}

interface SchematicAttachJunctionToVariant3 {
    at: SchematicAttachJunctionToVariant3At;
    wire: string;
}

interface SchematicAttachJunctionToVariant3At {
    x_nm: number;
    y_nm: number;
}

interface SchematicBreakWireAt {
    x_nm: number;
    y_nm: number;
}

interface SchematicBreakWireParams {
    at: SchematicBreakWireAt;
    expected_revision: number;
    sheet?: string;
    wire: string;
}

interface SchematicCleanUpWiresItems {
    net_labels?: string[];
    no_connects?: (SchematicCleanUpWiresItemsNoConnectsItemJunction | SchematicCleanUpWiresItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface SchematicCleanUpWiresItemsNoConnectsItemJunction {
    junction: string;
}

interface SchematicCleanUpWiresItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface SchematicCleanUpWiresParams {
    expected_revision: number;
    items: SchematicCleanUpWiresItems;
    sheet?: string;
}

interface SchematicCompletePackagesParams {
    dry_run?: boolean;
    expected_revision: number;
    /** @default "none" */
    scope?: "none" | "project" | "sheet";
    sheet?: string;
}

interface SchematicConnectPinsFrom {
    symbol: string;
    terminal: string;
}

interface SchematicConnectPinsParams {
    expected_revision: number;
    from: SchematicConnectPinsFrom;
    sheet?: string;
    to: SchematicConnectPinsTo;
}

interface SchematicConnectPinsTo {
    symbol: string;
    terminal: string;
}

interface SchematicCopyItems {
    net_labels?: string[];
    no_connects?: (SchematicCopyItemsNoConnectsItemJunction | SchematicCopyItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface SchematicCopyItemsNoConnectsItemJunction {
    junction: string;
}

interface SchematicCopyItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface SchematicCopyParams {
    expected_revision: number;
    items: SchematicCopyItems;
    objects?: string[];
    sheet?: string;
}

interface SchematicCreateSheetParams {
    expected_revision: number;
    name: string;
    sheet?: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicCutItems {
    net_labels?: string[];
    no_connects?: (SchematicCutItemsNoConnectsItemJunction | SchematicCutItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface SchematicCutItemsNoConnectsItemJunction {
    junction: string;
}

interface SchematicCutItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface SchematicCutParams {
    expected_revision: number;
    items: SchematicCutItems;
    objects?: string[];
    sheet?: string;
}

interface SchematicDeleteHierarchicalLabelParams {
    expected_revision: number;
    id: string;
    sheet?: string;
}

interface SchematicDeleteItemsItems {
    net_labels?: string[];
    no_connects?: (SchematicDeleteItemsItemsNoConnectsItemJunction | SchematicDeleteItemsItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface SchematicDeleteItemsItemsNoConnectsItemJunction {
    junction: string;
}

interface SchematicDeleteItemsItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface SchematicDeleteItemsParams {
    expected_revision: number;
    items: SchematicDeleteItemsItems;
    sheet?: string;
}

interface SchematicDeleteNetLabelParams {
    dry_run?: boolean;
    expected_revision: number;
    id: string;
    sheet?: string;
}

interface SchematicDeleteSymbolParams {
    expected_revision: number;
    sheet?: string;
    symbol: string;
}

interface SchematicDeleteTextParams {
    expected_revision: number;
    id: string;
    sheet?: string;
}

interface SchematicDeleteWireParams {
    expected_revision: number;
    sheet?: string;
    wire: string;
}

interface SchematicDeleteWireSegmentAt {
    x_nm: number;
    y_nm: number;
}

interface SchematicDeleteWireSegmentParams {
    at: SchematicDeleteWireSegmentAt;
    expected_revision: number;
    sheet?: string;
    wire: string;
}

interface SchematicDrawWireBendsItem {
    x_nm: number;
    y_nm: number;
}

interface SchematicDrawWireFromJunction {
    junction: string;
}

interface SchematicDrawWireFromLabel {
    label: string;
}

interface SchematicDrawWireFromNetLabel {
    net_label: string;
}

interface SchematicDrawWireFromSheetPin {
    sheet_pin: string;
}

interface SchematicDrawWireFromVariant1 {
    symbol: string;
    terminal: string;
}

interface SchematicDrawWireFromVariant3 {
    x_nm: number;
    y_nm: number;
}

interface SchematicDrawWireFromVariant4 {
    at: SchematicDrawWireFromVariant4At;
    wire: string;
}

interface SchematicDrawWireFromVariant4At {
    x_nm: number;
    y_nm: number;
}

interface SchematicDrawWireParams {
    /** @default true */
    auto_heal?: boolean;
    bends: SchematicDrawWireBendsItem[];
    expected_revision: number;
    from: SchematicDrawWireFromJunction | SchematicDrawWireFromLabel | SchematicDrawWireFromNetLabel | SchematicDrawWireFromSheetPin | SchematicDrawWireFromVariant1 | SchematicDrawWireFromVariant3 | SchematicDrawWireFromVariant4;
    sheet?: string;
    to: SchematicDrawWireToJunction | SchematicDrawWireToLabel | SchematicDrawWireToNetLabel | SchematicDrawWireToSheetPin | SchematicDrawWireToVariant1 | SchematicDrawWireToVariant3 | SchematicDrawWireToVariant4;
}

interface SchematicDrawWireToJunction {
    junction: string;
}

interface SchematicDrawWireToLabel {
    label: string;
}

interface SchematicDrawWireToNetLabel {
    net_label: string;
}

interface SchematicDrawWireToSheetPin {
    sheet_pin: string;
}

interface SchematicDrawWireToVariant1 {
    symbol: string;
    terminal: string;
}

interface SchematicDrawWireToVariant3 {
    x_nm: number;
    y_nm: number;
}

interface SchematicDrawWireToVariant4 {
    at: SchematicDrawWireToVariant4At;
    wire: string;
}

interface SchematicDrawWireToVariant4At {
    x_nm: number;
    y_nm: number;
}

interface SchematicEditHierarchicalLabelParams {
    direction: "bidirectional" | "input" | "output" | "passive" | "tri_state";
    expected_revision: number;
    id: string;
    name: string;
    sheet?: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicHealWiresItems {
    net_labels?: string[];
    no_connects?: (SchematicHealWiresItemsNoConnectsItemJunction | SchematicHealWiresItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface SchematicHealWiresItemsNoConnectsItemJunction {
    junction: string;
}

interface SchematicHealWiresItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface SchematicHealWiresParams {
    expected_revision: number;
    items: SchematicHealWiresItems;
    sheet?: string;
}

interface SchematicInspectBusMembersParams {
    id: string;
    sheet?: string;
}

interface SchematicJoinWiresAt {
    x_nm: number;
    y_nm: number;
}

interface SchematicJoinWiresParams {
    at?: SchematicJoinWiresAt;
    dry_run?: boolean;
    expected_revision: number;
    other: string;
    sheet?: string;
    wire: string;
}

interface SchematicMirrorItemsItems {
    net_labels?: string[];
    no_connects?: (SchematicMirrorItemsItemsNoConnectsItemJunction | SchematicMirrorItemsItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface SchematicMirrorItemsItemsNoConnectsItemJunction {
    junction: string;
}

interface SchematicMirrorItemsItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface SchematicMirrorItemsParams {
    axis: "horizontal" | "vertical";
    expected_revision: number;
    items: SchematicMirrorItemsItems;
    sheet?: string;
}

interface SchematicMirrorSymbolParams {
    axis: "horizontal" | "vertical";
    expected_revision: number;
    sheet?: string;
    symbol: string;
}

interface SchematicMoveItemsItems {
    net_labels?: string[];
    no_connects?: (SchematicMoveItemsItemsNoConnectsItemJunction | SchematicMoveItemsItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface SchematicMoveItemsItemsNoConnectsItemJunction {
    junction: string;
}

interface SchematicMoveItemsItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface SchematicMoveItemsParams {
    /** @default true */
    auto_heal?: boolean;
    /** @default false */
    disconnect?: boolean;
    dx_nm: number;
    dy_nm: number;
    expected_revision: number;
    items: SchematicMoveItemsItems;
    sheet?: string;
}

interface SchematicMoveJunctionParams {
    /** @default true */
    auto_heal?: boolean;
    expected_revision: number;
    junction: string;
    sheet?: string;
    to: SchematicMoveJunctionTo;
}

interface SchematicMoveJunctionTo {
    x_nm: number;
    y_nm: number;
}

interface SchematicMoveSheetParams {
    expected_revision: number;
    id: string;
    sheet?: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicMoveSheetPinParams {
    expected_revision: number;
    id: string;
    pin: string;
    sheet?: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicMoveSymbolParams {
    /** @default true */
    auto_heal?: boolean;
    /** @default false */
    disconnect?: boolean;
    expected_revision: number;
    rotation?: 0 | 90 | 180 | 270;
    sheet?: string;
    symbol: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicMoveWireCornerAt {
    x_nm: number;
    y_nm: number;
}

interface SchematicMoveWireCornerParams {
    at: SchematicMoveWireCornerAt;
    /** @default true */
    auto_heal?: boolean;
    expected_revision: number;
    sheet?: string;
    to: SchematicMoveWireCornerTo;
    wire: string;
}

interface SchematicMoveWireCornerTo {
    x_nm: number;
    y_nm: number;
}

interface SchematicMoveWireSegmentAt {
    x_nm: number;
    y_nm: number;
}

interface SchematicMoveWireSegmentParams {
    at: SchematicMoveWireSegmentAt;
    /** @default true */
    auto_heal?: boolean;
    connect_ends?: string[];
    expected_revision: number;
    sheet?: string;
    to: SchematicMoveWireSegmentTo;
    wire: string;
}

interface SchematicMoveWireSegmentTo {
    x_nm: number;
    y_nm: number;
}

interface SchematicPasteParams {
    expected_revision: number;
    net_name_suffix?: string;
    references?: "preserve" | "renumber";
    reuse_sheets?: boolean;
    rotation?: 0 | 90 | 180 | 270;
    sheet?: string;
    text: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicPlaceNetLabelParams {
    dry_run?: boolean;
    expected_revision: number;
    name: string;
    rotation?: 0 | 90 | 180 | 270;
    shape?: "bidirectional" | "input" | "output" | "passive" | "tri_state" | null;
    sheet?: string;
    style: "bus" | "global" | "local";
    text?: SchematicPlaceNetLabelText;
    x_nm: number;
    y_nm: number;
}

interface SchematicPlaceNetLabelText {
    align: "end" | "middle" | "start";
    height_nm: number;
    offset: SchematicPlaceNetLabelTextOffset | null;
    rotation: 0 | 90 | 180 | 270;
    show_name: boolean;
    visible: boolean;
}

interface SchematicPlaceNetLabelTextOffset {
    x_nm: number;
    y_nm: number;
}

interface SchematicPlacePartManufacturer {
    id: string;
    library: string;
    revision: number;
}

interface SchematicPlacePartParams {
    /** @default true */
    auto_heal?: boolean;
    definition: string;
    definition_digest: string;
    definition_revision: number;
    expected_revision: number;
    library: string;
    manufacturer?: SchematicPlacePartManufacturer | null;
    manufacturer_digest?: string;
    package?: string | null;
    requirements?: Record<string, SchematicPlacePartRequirementsValueOneOf | SchematicPlacePartRequirementsValueRange | SchematicPlacePartRequirementsValueVariant1>;
    rotation?: 0 | 90 | 180 | 270;
    sheet?: string;
    unit?: string;
    value?: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicPlacePartRequirementsValueOneOf {
    operator: "one_of";
    values: SchematicPlacePartRequirementsValueOneOfValuesItem[];
}

interface SchematicPlacePartRequirementsValueOneOfValuesItem {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface SchematicPlacePartRequirementsValueRange {
    maximum: SchematicPlacePartRequirementsValueRangeMaximum;
    minimum: SchematicPlacePartRequirementsValueRangeMinimum;
    operator: "range";
}

interface SchematicPlacePartRequirementsValueRangeMaximum {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface SchematicPlacePartRequirementsValueRangeMinimum {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface SchematicPlacePartRequirementsValueVariant1 {
    operator: "at_least" | "at_most" | "exact";
    value: SchematicPlacePartRequirementsValueVariant1Value;
}

interface SchematicPlacePartRequirementsValueVariant1Value {
    type: "boolean" | "choice" | "integer" | "quantity" | "text";
    unit?: string;
    value: unknown;
}

interface SchematicPlaceResistorParams {
    /** @default true */
    auto_heal?: boolean;
    expected_revision: number;
    sheet?: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicPlaceSheetParams {
    child: string;
    expected_revision: number;
    sheet?: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicPlaceSymbolParams {
    /** @default true */
    auto_heal?: boolean;
    definition: string;
    definition_digest?: string;
    definition_revision?: number;
    expected_revision: number;
    library?: string;
    rotation?: 0 | 90 | 180 | 270;
    sheet?: string;
    unit?: string;
    value?: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicPlaceTextParams {
    align?: "end" | "middle" | "start";
    expected_revision: number;
    height_nm?: number;
    rotation?: 0 | 90 | 180 | 270;
    sheet?: string;
    text: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicPlaceUnitParams {
    /** @default true */
    auto_heal?: boolean;
    component: string;
    expected_revision: number;
    rotation?: 0 | 90 | 180 | 270;
    sheet?: string;
    unit: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicPrepareTextPasteParams {
    expected_revision: number;
    net_name_suffix?: string;
    spacing_nm: number;
    style: "global" | "local";
    text: string;
}

interface SchematicPreviewSplitSheetItems {
    net_labels?: string[];
    no_connects?: (SchematicPreviewSplitSheetItemsNoConnectsItemJunction | SchematicPreviewSplitSheetItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface SchematicPreviewSplitSheetItemsNoConnectsItemJunction {
    junction: string;
}

interface SchematicPreviewSplitSheetItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface SchematicPreviewSplitSheetParams {
    expected_revision?: number;
    items: SchematicPreviewSplitSheetItems;
    name: string;
    sheet?: string;
}

interface SchematicPreviewWireCleanupItems {
    net_labels?: string[];
    no_connects?: (SchematicPreviewWireCleanupItemsNoConnectsItemJunction | SchematicPreviewWireCleanupItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface SchematicPreviewWireCleanupItemsNoConnectsItemJunction {
    junction: string;
}

interface SchematicPreviewWireCleanupItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface SchematicPreviewWireCleanupParams {
    expected_revision?: number;
    items: SchematicPreviewWireCleanupItems;
    sheet?: string;
}

interface SchematicRemoveSheetParams {
    expected_revision: number;
    id: string;
    sheet?: string;
}

interface SchematicResizeSheetParams {
    expected_revision: number;
    height_nm: number;
    id: string;
    sheet?: string;
    width_nm: number;
    x_nm: number;
    y_nm: number;
}

interface SchematicRotateSymbolParams {
    expected_revision: number;
    sheet?: string;
    symbol: string;
}

interface SchematicSetNetLabelParams {
    /** @default true */
    auto_heal?: boolean;
    dry_run?: boolean;
    expected_revision: number;
    id: string;
    /** @default false */
    keep_connected?: boolean;
    name: string;
    rotation?: 0 | 90 | 180 | 270;
    shape?: "bidirectional" | "input" | "output" | "passive" | "tri_state" | null;
    sheet?: string;
    style: "bus" | "global" | "local";
    text?: SchematicSetNetLabelText;
    x_nm: number;
    y_nm: number;
}

interface SchematicSetNetLabelText {
    align: "end" | "middle" | "start";
    height_nm: number;
    offset: SchematicSetNetLabelTextOffset | null;
    rotation: 0 | 90 | 180 | 270;
    show_name: boolean;
    visible: boolean;
}

interface SchematicSetNetLabelTextOffset {
    x_nm: number;
    y_nm: number;
}

interface SchematicSetNoConnectParams {
    expected_revision: number;
    marked: boolean;
    target: SchematicSetNoConnectTargetJunction | SchematicSetNoConnectTargetVariant1;
}

interface SchematicSetNoConnectTargetJunction {
    junction: string;
}

interface SchematicSetNoConnectTargetVariant1 {
    part: string;
    terminal: string;
}

interface SchematicSetSymbolFieldsFieldLayoutValue {
    align: "end" | "middle" | "start";
    height_nm: number;
    offset: SchematicSetSymbolFieldsFieldLayoutValueOffset | null;
    rotation: 0 | 90 | 180 | 270;
    show_name: boolean;
    visible: boolean;
}

interface SchematicSetSymbolFieldsFieldLayoutValueOffset {
    x_nm: number;
    y_nm: number;
}

interface SchematicSetSymbolFieldsMetadata {
    attributes: SchematicSetSymbolFieldsMetadataAttributes;
    fields: Record<string, SchematicSetSymbolFieldsMetadataFieldsValue>;
}

interface SchematicSetSymbolFieldsMetadataAttributes {
    do_not_populate: boolean;
    exclude_from_board: boolean;
    exclude_from_bom: boolean;
    exclude_from_position_files: boolean;
    exclude_from_simulation: boolean;
}

interface SchematicSetSymbolFieldsMetadataFieldsValue {
    name: string;
    value: string;
}

interface SchematicSetSymbolFieldsParams {
    /** @default true */
    auto_heal?: boolean;
    designator_locked?: boolean;
    dry_run?: boolean;
    expected_revision: number;
    field_layout?: Record<string, SchematicSetSymbolFieldsFieldLayoutValue>;
    metadata?: SchematicSetSymbolFieldsMetadata;
    reference?: string;
    rotation?: 0 | 90 | 180 | 270;
    sheet?: string;
    symbol: string;
    value?: string;
    x_nm?: number;
    y_nm?: number;
}

interface SchematicSetTextParams {
    align?: "end" | "middle" | "start";
    expected_revision: number;
    height_nm?: number;
    id: string;
    rotation?: 0 | 90 | 180 | 270;
    sheet?: string;
    text: string;
    x_nm: number;
    y_nm: number;
}

interface SchematicSliceWireAt {
    x_nm: number;
    y_nm: number;
}

interface SchematicSliceWireParams {
    at: SchematicSliceWireAt;
    expected_revision: number;
    sheet?: string;
    wire: string;
}

interface SchematicSplitSheetItems {
    net_labels?: string[];
    no_connects?: (SchematicSplitSheetItemsNoConnectsItemJunction | SchematicSplitSheetItemsNoConnectsItemVariant1)[];
    symbols: string[];
    texts?: string[];
    wires: string[];
}

interface SchematicSplitSheetItemsNoConnectsItemJunction {
    junction: string;
}

interface SchematicSplitSheetItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

/** Dependent required: `x_nm` requires `y_nm`; `y_nm` requires `x_nm`. */
interface SchematicSplitSheetParams {
    expected_revision: number;
    items: SchematicSplitSheetItems;
    name: string;
    sheet?: string;
    x_nm?: number;
    y_nm?: number;
}

interface SheetCreateParams {
    expected_revision: number;
    name: string;
}

interface SheetDeleteParams {
    expected_revision: number;
    sheet: string;
}

interface SheetRenameParams {
    expected_revision: number;
    name: string;
    sheet: string;
}

interface SheetSetPageAt {
    x_nm: number;
    y_nm: number;
}

interface SheetSetPageParams {
    at?: SheetSetPageAt;
    expected_revision: number;
    orientation: "landscape" | "portrait";
    paper: "a0" | "a1" | "a2" | "a3" | "a4";
    sheet: string;
}

interface SheetSetTemplateParams {
    expected_revision: number;
    sheet: string;
    template: SheetSetTemplateTemplate | null;
}

interface SheetSetTemplateTemplate {
    library: string;
    name: string;
    revision: number;
}

interface UiAtParams {
    handle: string;
    window: number;
}

interface UiClickModifiers {
    alt?: boolean;
    command?: boolean;
    ctrl?: boolean;
    shift?: boolean;
}

interface UiClickParams {
    /** @default "left" */
    button?: "left" | "middle" | "right";
    layout?: number;
    modifiers?: UiClickModifiers;
    target: UiClickTargetHandle | UiClickTargetVariant2;
    window: number;
}

interface UiClickTargetHandle {
    handle: string;
}

interface UiClickTargetVariant2 {
    x: number;
    y: number;
}

interface UiDragFromHandle {
    handle: string;
}

interface UiDragFromVariant2 {
    x: number;
    y: number;
}

interface UiDragModifiers {
    alt?: boolean;
    command?: boolean;
    ctrl?: boolean;
    shift?: boolean;
}

interface UiDragParams {
    /** @default "left" */
    button?: "left" | "middle" | "right";
    from: UiDragFromHandle | UiDragFromVariant2;
    layout?: number;
    modifiers?: UiDragModifiers;
    steps: number;
    to: UiDragToHandle | UiDragToVariant2;
    window: number;
}

interface UiDragToHandle {
    handle: string;
}

interface UiDragToVariant2 {
    x: number;
    y: number;
}

interface UiHandlesParams {
    prefix?: string;
    window: number;
}

interface UiKeyModifiers {
    alt?: boolean;
    command?: boolean;
    ctrl?: boolean;
    shift?: boolean;
}

interface UiKeyParams {
    key: string;
    layout?: number;
    modifiers?: UiKeyModifiers;
    window: number;
}

interface UiMoveParams {
    layout?: number;
    target: UiMoveTargetHandle | UiMoveTargetVariant2;
    window: number;
}

interface UiMoveTargetHandle {
    handle: string;
}

interface UiMoveTargetVariant2 {
    x: number;
    y: number;
}

interface UiProjectAt {
    x_nm: number;
    y_nm: number;
}

interface UiProjectParams {
    at: UiProjectAt;
    view: number;
}

interface UiResizeParams {
    height: number;
    width: number;
    window: number;
}

interface UiScreenshotParams {
    /** @default 2048 */
    max_side?: number;
    view?: number;
    window: number;
}

interface UiScrollModifiers {
    alt?: boolean;
    command?: boolean;
    ctrl?: boolean;
    shift?: boolean;
}

interface UiScrollParams {
    delta_x: number;
    delta_y: number;
    layout?: number;
    modifiers?: UiScrollModifiers;
    target: UiScrollTargetHandle | UiScrollTargetVariant2;
    window: number;
}

interface UiScrollTargetHandle {
    handle: string;
}

interface UiScrollTargetVariant2 {
    x: number;
    y: number;
}

interface UiTextParams {
    layout?: number;
    text: string;
    window: number;
}

interface UiWindowParams {
    window: number;
}

interface ViewCenterAt {
    x_nm: number;
    y_nm: number;
}

interface ViewCenterParams {
    at: ViewCenterAt;
    view: number;
}

interface ViewCloseParams {
    view: number;
}

interface ViewDetachParams {
    view: number;
}

interface ViewDockParams {
    beside?: number;
    scope?: "pane" | "window";
    side?: "bottom" | "left" | "right" | "top";
    view: number;
}

interface ViewFitParams {
    view: number;
}

interface ViewFocusParams {
    view: number;
}

interface ViewHighlightNetParams {
    expected_revision: number;
    history_root_revision: number;
    target: ViewHighlightNetTargetClear | ViewHighlightNetTargetCopper | ViewHighlightNetTargetNet | ViewHighlightNetTargetPad | ViewHighlightNetTargetWire;
    view: number;
}

interface ViewHighlightNetTargetClear {
    kind: "clear";
}

interface ViewHighlightNetTargetCopper {
    id: string;
    kind: "copper";
}

interface ViewHighlightNetTargetNet {
    index: number;
    kind: "net";
}

interface ViewHighlightNetTargetPad {
    footprint: string;
    kind: "pad";
    pad: string;
}

interface ViewHighlightNetTargetWire {
    kind: "wire";
    wire: string;
}

interface ViewLocateTrackParams {
    board: string;
    expected_revision: number;
    history_root_revision: number;
    track: string;
    view: number;
}

interface ViewNavigateLayerParams {
    direction: "back" | "front" | "next" | "previous";
    view: number;
}

interface ViewOpenBesideParams {
    beside?: number;
    side?: "bottom" | "left" | "right" | "top";
    view: number;
}

interface ViewOpenSheetParams {
    sheet: string;
    view: number;
}

interface ViewOpenWindowParams {
    view: number;
}

interface ViewReorderParams {
    target: number;
    view: number;
}

interface ViewSelectFootprintsParams {
    element?: "footprint" | "reference";
    footprints: string[];
    view: number;
}

interface ViewSelectInspectionParams {
    expected_revision: number;
    history_root_revision: number;
    mode?: "add" | "replace" | "toggle";
    targets: (ViewSelectInspectionTargetsItemPad | ViewSelectInspectionTargetsItemTerminal)[];
    view: number;
}

interface ViewSelectInspectionTargetsItemPad {
    board: string;
    footprint: string;
    kind: "pad";
    pad: string;
    project: string;
}

interface ViewSelectInspectionTargetsItemTerminal {
    kind: "terminal";
    project: string;
    sheet: string;
    symbol: string;
    terminal: string;
}

interface ViewSelectItems {
    net_labels?: string[];
    no_connects?: (ViewSelectItemsNoConnectsItemJunction | ViewSelectItemsNoConnectsItemVariant1)[];
    symbols: string[];
    wires: string[];
}

interface ViewSelectItemsNoConnectsItemJunction {
    junction: string;
}

interface ViewSelectItemsNoConnectsItemVariant1 {
    part: string;
    terminal: string;
}

interface ViewSelectParams {
    items: ViewSelectItems;
    view: number;
}

interface ViewSetBoardFlippedParams {
    flipped: boolean;
    view: number;
}

interface ViewSetGridParams {
    snap?: boolean;
    spacing_nm?: number;
    view: number;
}

interface ViewSetLayerColorParams {
    color: string | null;
    layer: string;
    view: number;
}

interface ViewSetLayerParams {
    active?: boolean;
    layer: string;
    view: number;
    visible?: boolean;
}

interface ViewSetLayerVisibilityParams {
    mode: "active" | "all";
    view: number;
}

interface ViewSetNetColorParams {
    color: string | null;
    net: string;
    view: number;
}

interface ViewSetNetColorsVisibilityParams {
    view: number;
    visible: boolean;
}

interface ViewSetNetNamesVisibilityParams {
    view: number;
    visible: boolean;
}

interface ViewSetPanelPositionParams {
    height?: number;
    panel: "layers" | "preview" | "properties" | "selection_filters";
    position: "floating" | "left" | "right";
    view: number;
    width?: number;
    x?: number;
    y?: number;
}

interface ViewSetRatsnestVisibilityParams {
    view: number;
    visible: boolean;
}

interface ViewSetRenderCardParams {
    card: "browser" | "layers" | "visibility_filters";
    collapsed: boolean;
    view: number;
}

interface ViewSetRenderOrientationParams {
    orientation: "back" | "bottom" | "front" | "isometric" | "left" | "right" | "top";
    view: number;
}

interface ViewSetRenderVisibilityParams {
    filter: "layout_copper_colors" | "plating" | "pours" | "smd" | "substrate" | "through_hole" | "tracks" | "vias";
    view: number;
    visible: boolean;
}

interface ViewSetSelectionFiltersParams {
    collapsed?: boolean;
    footprints?: boolean;
    graphics?: boolean;
    include_locked?: boolean;
    labels?: boolean;
    no_connects?: boolean;
    open?: boolean;
    pads?: boolean;
    pins?: boolean;
    sheets?: boolean;
    symbols?: boolean;
    tracks?: boolean;
    vias?: boolean;
    view: number;
    wires?: boolean;
}

interface ViewSetWorkspaceParams {
    placement?: "beside" | "here" | "window";
    view: number;
    workspace: "board" | "schematic";
}

interface ViewSplitParams {
    split: boolean;
    view: number;
}

interface ViewZoomParams {
    view: number;
    zoom_percent: number;
}

interface ViewZoomToSelectionParams {
    view: number;
}

interface WindowCloseParams {
    window: number;
}

interface WindowSetCatalogModeParams {
    mode: "compact" | "expanded";
    repeat?: boolean;
    window: number;
}

interface WindowSetPanelParams {
    open: boolean;
    panel: "browser" | "nets" | "parts" | "properties" | "selection_filters";
    window: number;
}

interface WindowSetRibbonTabParams {
    tab: "analyze" | "capture" | "draw" | "layout" | "libraries" | "manage" | "manufacture" | "route" | "sheets" | "view";
    window: number;
}

/** Project commands in the `annotate` namespace. */
interface AnnotateNamespace {
    apply(options: AnnotateApplyParams): CommandResult;
    preview(options?: AnnotatePreviewParams): CommandResult;
}

/** Live-editor window commands in the `app` namespace (scope: `window`). */
interface AppNamespace {
    board_image(options: AppBoardImageParams): CommandResult;
    library_browse(options: AppLibraryBrowseParams): CommandResult;
    library_catalog_edit(options: AppLibraryCatalogEditParams): CommandResult;
    library_close(options: AppLibraryCloseParams): CommandResult;
    library_copy(options: AppLibraryCopyParams): CommandResult;
    library_delete_footprint(options: AppLibraryDeleteFootprintParams): CommandResult;
    library_delete_part(options: AppLibraryDeletePartParams): CommandResult;
    library_delete_symbol(options: AppLibraryDeleteSymbolParams): CommandResult;
    library_edit(options: AppLibraryEditParams): CommandResult;
    library_focus(options?: AppLibraryFocusParams): CommandResult;
    library_fork_selected(options: AppLibraryForkSelectedParams): CommandResult;
    library_new(options: AppLibraryNewParams): CommandResult;
    library_open(): CommandResult;
    library_pin_remap(options: AppLibraryPinRemapParams): CommandResult;
    library_publish(options: AppLibraryPublishParams): CommandResult;
    library_save(options: AppLibrarySaveParams): CommandResult;
    library_source(options: AppLibrarySourceParams): CommandResult;
    library_view(options: AppLibraryViewParams): CommandResult;
    open_fabrication_package(options: AppOpenFabricationPackageParams): CommandResult;
    part_edit(options: AppPartEditParams): CommandResult;
    part_focus(options: AppPartFocusParams): CommandResult;
    part_history(options: AppPartHistoryParams): CommandResult;
    part_new(options?: AppPartNewParams): CommandResult;
    part_orderable(options: AppPartOrderableParams): CommandResult;
    part_reference(options: AppPartReferenceParams): CommandResult;
    set_fabrication_layer(options: AppSetFabricationLayerParams): CommandResult;
    set_home(options: AppSetHomeParams): CommandResult;
    set_preferences(options?: AppSetPreferencesParams): CommandResult;
    set_render_board(options: AppSetRenderBoardParams): CommandResult;
    set_workspace(options: AppSetWorkspaceParams): CommandResult;
    update_pcb(options: AppUpdatePcbParams): CommandResult;
}

/** Live-editor window commands in the `arrangement` namespace (scope: `window`). */
interface ArrangementNamespace {
    create(options: ArrangementCreateParams): CommandResult;
    delete(options: ArrangementDeleteParams): CommandResult;
    rename(options: ArrangementRenameParams): CommandResult;
    select(options: ArrangementSelectParams): CommandResult;
}

/** Project commands in the `edit` namespace. */
interface EditNamespace {
    redo(): CommandResult;
    undo(): CommandResult;
}

/** Project commands in the `electrical_intent` namespace. */
interface ElectricalIntentNamespace {
    inspect(options: ElectricalIntentInspectParams): CommandResult;
    set(options: ElectricalIntentSetParams): CommandResult;
}

/** Live-editor window commands in the `file` namespace (scope: `window`). */
interface FileNamespace {
    abandon(options: FileAbandonParams): CommandResult;
    archive_folder(options: FileArchiveFolderParams): CommandResult;
    close(): CommandResult;
    import_kicad(options: FileImportKicadParams): CommandResult;
    open(options: FileOpenParams): CommandResult;
    open_example(options: FileOpenExampleParams): CommandResult;
    save(): CommandResult;
    save_as(options: FileSaveAsParams): CommandResult;
}

/** Project commands in the `library` namespace. */
interface LibraryNamespace {
    apply_adoption(options: LibraryApplyAdoptionParams): CommandResult;
    available_revisions(): CommandResult;
    check(options: LibraryCheckParams): CommandResult;
    lifecycle_assertion(options: LibraryLifecycleAssertionParams): CommandResult;
    list_sources(): CommandResult;
    load_source(options: LibraryLoadSourceParams): CommandResult;
    parse_quantity(options: LibraryParseQuantityParams): CommandResult;
    prepare_part_publication(options: LibraryPreparePartPublicationParams): CommandResult;
    prepare_publication(options: LibraryPreparePublicationParams): CommandResult;
    preview_adoption(options: LibraryPreviewAdoptionParams): CommandResult;
    preview_footprint_revision(options: LibraryPreviewFootprintRevisionParams): CommandResult;
    preview_pin_remap(options: LibraryPreviewPinRemapParams): CommandResult;
    preview_pin_table(options: LibraryPreviewPinTableParams): CommandResult;
    read_symbol(options?: LibraryReadSymbolParams): CommandResult;
    remove_source(options: LibraryRemoveSourceParams): CommandResult;
    resolve_part(options: LibraryResolvePartParams): CommandResult;
    search(options?: LibrarySearchParams): CommandResult;
    where_used(options: LibraryWhereUsedParams): CommandResult;
}

/** Project commands in the `net_classes` namespace. */
interface NetClassesNamespace {
    create(options: NetClassesCreateParams): CommandResult;
    inspect(): CommandResult;
    remove(options: NetClassesRemoveParams): CommandResult;
    resolve(options: NetClassesResolveParams): CommandResult;
    update(options: NetClassesUpdateParams): CommandResult;
}

/** Project commands in the `nets` namespace. */
interface NetsNamespace {
    create_pair(options: NetsCreatePairParams): CommandResult;
    inspect_appearance(options: NetsInspectAppearanceParams): CommandResult;
    inspect_classes(options?: NetsInspectClassesParams): CommandResult;
    promote(options: NetsPromoteParams): CommandResult;
    remove_pair(options: NetsRemovePairParams): CommandResult;
    resolve_ambiguity(options: NetsResolveAmbiguityParams): CommandResult;
    set_appearance(options: NetsSetAppearanceParams): CommandResult;
    set_classes(options: NetsSetClassesParams): CommandResult;
    set_properties(options: NetsSetPropertiesParams): CommandResult;
    sheet_overview(options?: NetsSheetOverviewParams): CommandResult;
    update_pair(options: NetsUpdatePairParams): CommandResult;
}

/** Project commands in the `parameter` namespace. */
interface ParameterNamespace {
    list(options: ParameterListParams): CommandResult;
    resolve(options: ParameterResolveParams): CommandResult;
    set(options: ParameterSetParams): CommandResult;
}

/** Project commands in the `part` namespace. */
interface PartNamespace {
    inspect_fields(): CommandResult;
    set_fields(options: PartSetFieldsParams): CommandResult;
    set_selection(options: PartSetSelectionParams): CommandResult;
}

/** Project commands in the `part_groups` namespace. */
interface PartGroupsNamespace {
    create(options: PartGroupsCreateParams): CommandResult;
    inspect(): CommandResult;
    remove(options: PartGroupsRemoveParams): CommandResult;
    update(options: PartGroupsUpdateParams): CommandResult;
}

/** Project commands in the `part_instances` namespace. */
interface PartInstancesNamespace {
    inspect_groups(options?: PartInstancesInspectGroupsParams): CommandResult;
    set_groups(options: PartInstancesSetGroupsParams): CommandResult;
    set_pin_function(options: PartInstancesSetPinFunctionParams): CommandResult;
}

/** Project commands in the `pcb` namespace. */
interface PcbNamespace {
    add_drawing(options: PcbAddDrawingParams): CommandResult;
    add_relation(options: PcbAddRelationParams): CommandResult;
    add_tracks(options: PcbAddTracksParams): CommandResult;
    add_via(options: PcbAddViaParams): CommandResult;
    add_zone(options: PcbAddZoneParams): CommandResult;
    adopt_assembly_profile(options: PcbAdoptAssemblyProfileParams): CommandResult;
    align_footprints(options: PcbAlignFootprintsParams): CommandResult;
    analyze_track_capacity(options: PcbAnalyzeTrackCapacityParams): CommandResult;
    analyze_voltage_drop(options: PcbAnalyzeVoltageDropParams): CommandResult;
    apply_footprint_revision(options: PcbApplyFootprintRevisionParams): CommandResult;
    apply_relation_preview(options: PcbApplyRelationPreviewParams): CommandResult;
    apply_update(options: PcbApplyUpdateParams): CommandResult;
    assign_footprint(options: PcbAssignFootprintParams): CommandResult;
    cancel_board_setup_preview(options: PcbCancelBoardSetupPreviewParams): CommandResult;
    cancel_relation_preview(options: PcbCancelRelationPreviewParams): CommandResult;
    cancel_update(options: PcbCancelUpdateParams): CommandResult;
    check_assembly(options?: PcbCheckAssemblyParams): CommandResult;
    check_design(options?: PcbCheckDesignParams): CommandResult;
    copy(options: PcbCopyParams): CommandResult;
    create_board(options: PcbCreateBoardParams): CommandResult;
    cut(options: PcbCutParams): CommandResult;
    delete_drawing(options: PcbDeleteDrawingParams): CommandResult;
    delete_footprints(options: PcbDeleteFootprintsParams): CommandResult;
    delete_items(options: PcbDeleteItemsParams): CommandResult;
    delete_relations(options: PcbDeleteRelationsParams): CommandResult;
    delete_tracks(options: PcbDeleteTracksParams): CommandResult;
    delete_zones(options: PcbDeleteZonesParams): CommandResult;
    edit_relation(options: PcbEditRelationParams): CommandResult;
    edit_teardrops(options: PcbEditTeardropsParams): CommandResult;
    export_assembly(options?: PcbExportAssemblyParams): CommandResult;
    export_fabrication(options?: PcbExportFabricationParams): CommandResult;
    export_netlist(options?: PcbExportNetlistParams): CommandResult;
    feature_catalog(options?: PcbFeatureCatalogParams): CommandResult;
    initialize_board_setup(options: PcbInitializeBoardSetupParams): CommandResult;
    initialize_update_baseline(options: PcbInitializeUpdateBaselineParams): CommandResult;
    inspect_layer_groups(options?: PcbInspectLayerGroupsParams): CommandResult;
    inspect_region(options: PcbInspectRegionParams): CommandResult;
    inspect_zone_fill(options?: PcbInspectZoneFillParams): CommandResult;
    measure_routes(options: PcbMeasureRoutesParams): CommandResult;
    merge_tracks(options: PcbMergeTracksParams): CommandResult;
    move_items(options: PcbMoveItemsParams): CommandResult;
    move_tracks(options: PcbMoveTracksParams): CommandResult;
    paste(options: PcbPasteParams): CommandResult;
    place_assigned_footprint(options: PcbPlaceAssignedFootprintParams): CommandResult;
    place_assigned_footprints(options: PcbPlaceAssignedFootprintsParams): CommandResult;
    place_footprint(options: PcbPlaceFootprintParams): CommandResult;
    place_near_pad(options: PcbPlaceNearPadParams): CommandResult;
    placement_report(options?: PcbPlacementReportParams): CommandResult;
    plan_route(options: PcbPlanRouteParams): CommandResult;
    prepare_coordinate_paste(options: PcbPrepareCoordinatePasteParams): CommandResult;
    preview_assembly_profile(options: PcbPreviewAssemblyProfileParams): CommandResult;
    preview_board_setup(options: PcbPreviewBoardSetupParams): CommandResult;
    preview_relation(options: PcbPreviewRelationParams): CommandResult;
    preview_update(options: PcbPreviewUpdateParams): CommandResult;
    refill_zones(options?: PcbRefillZonesParams): CommandResult;
    relations(options?: PcbRelationsParams): CommandResult;
    reshape_tracks(options: PcbReshapeTracksParams): CommandResult;
    route_quality_report(options?: PcbRouteQualityReportParams): CommandResult;
    route_rules(options: PcbRouteRulesParams): CommandResult;
    set_arc_tracks(options: PcbSetArcTracksParams): CommandResult;
    set_assembly_profile(options: PcbSetAssemblyProfileParams): CommandResult;
    set_board_setup(options: PcbSetBoardSetupParams): CommandResult;
    set_copper_locked(options: PcbSetCopperLockedParams): CommandResult;
    set_drawing(options: PcbSetDrawingParams): CommandResult;
    set_footprint_reference_offset(options: PcbSetFootprintReferenceOffsetParams): CommandResult;
    set_footprint_reference_text(options: PcbSetFootprintReferenceTextParams): CommandResult;
    set_footprint_transform(options: PcbSetFootprintTransformParams): CommandResult;
    set_output_recipe(options: PcbSetOutputRecipeParams): CommandResult;
    set_pad_properties(options: PcbSetPadPropertiesParams): CommandResult;
    set_placement_origin(options: PcbSetPlacementOriginParams): CommandResult;
    set_rules(options: PcbSetRulesParams): CommandResult;
    set_silkscreen(options: PcbSetSilkscreenParams): CommandResult;
    set_test_point(options: PcbSetTestPointParams): CommandResult;
    set_track_width(options: PcbSetTrackWidthParams): CommandResult;
    set_via_net(options: PcbSetViaNetParams): CommandResult;
    set_via_protection(options: PcbSetViaProtectionParams): CommandResult;
    set_via_size(options: PcbSetViaSizeParams): CommandResult;
    set_zone(options: PcbSetZoneParams): CommandResult;
    unfill_zones(options?: PcbUnfillZonesParams): CommandResult;
    unroute_connection(options: PcbUnrouteConnectionParams): CommandResult;
    voltage_drop_context(options: PcbVoltageDropContextParams): CommandResult;
}

/** Project commands in the `project` namespace. */
interface ProjectNamespace {
    adopt_lifecycle(options: ProjectAdoptLifecycleParams): CommandResult;
    bom(options?: ProjectBomParams): CommandResult;
    compare_netlist(options: ProjectCompareNetlistParams): CommandResult;
    create_variant(options: ProjectCreateVariantParams): CommandResult;
    delete_variant(options: ProjectDeleteVariantParams): CommandResult;
    export_bom(options: ProjectExportBomParams): CommandResult;
    export_netlist(options?: ProjectExportNetlistParams): CommandResult;
    import_kicad_schematic(options: ProjectImportKicadSchematicParams): CommandResult;
    inspect_lifecycle(): CommandResult;
    inspect_variants(): CommandResult;
    "new"(options?: ProjectNewParams): CommandResult;
    rename(options: ProjectRenameParams): CommandResult;
    rename_variant(options: ProjectRenameVariantParams): CommandResult;
    set_variant_population(options: ProjectSetVariantPopulationParams): CommandResult;
}

/** Project commands in the `schematic` namespace. */
interface SchematicNamespace {
    add_hierarchical_label(options: SchematicAddHierarchicalLabelParams): CommandResult;
    attach_junction(options: SchematicAttachJunctionParams): CommandResult;
    break_wire(options: SchematicBreakWireParams): CommandResult;
    check_no_connects(): CommandResult;
    check_overlaps(): CommandResult;
    clean_up_wires(options: SchematicCleanUpWiresParams): CommandResult;
    complete_packages(options: SchematicCompletePackagesParams): CommandResult;
    connect_pins(options: SchematicConnectPinsParams): CommandResult;
    copy(options: SchematicCopyParams): CommandResult;
    create_sheet(options: SchematicCreateSheetParams): CommandResult;
    cut(options: SchematicCutParams): CommandResult;
    delete_hierarchical_label(options: SchematicDeleteHierarchicalLabelParams): CommandResult;
    delete_items(options: SchematicDeleteItemsParams): CommandResult;
    delete_net_label(options: SchematicDeleteNetLabelParams): CommandResult;
    delete_symbol(options: SchematicDeleteSymbolParams): CommandResult;
    delete_text(options: SchematicDeleteTextParams): CommandResult;
    delete_wire(options: SchematicDeleteWireParams): CommandResult;
    delete_wire_segment(options: SchematicDeleteWireSegmentParams): CommandResult;
    draw_wire(options: SchematicDrawWireParams): CommandResult;
    edit_hierarchical_label(options: SchematicEditHierarchicalLabelParams): CommandResult;
    erc_report(): CommandResult;
    heal_wires(options: SchematicHealWiresParams): CommandResult;
    inspect_bus_members(options: SchematicInspectBusMembersParams): CommandResult;
    join_wires(options: SchematicJoinWiresParams): CommandResult;
    mirror_items(options: SchematicMirrorItemsParams): CommandResult;
    mirror_symbol(options: SchematicMirrorSymbolParams): CommandResult;
    move_items(options: SchematicMoveItemsParams): CommandResult;
    move_junction(options: SchematicMoveJunctionParams): CommandResult;
    move_sheet(options: SchematicMoveSheetParams): CommandResult;
    move_sheet_pin(options: SchematicMoveSheetPinParams): CommandResult;
    move_symbol(options: SchematicMoveSymbolParams): CommandResult;
    move_wire_corner(options: SchematicMoveWireCornerParams): CommandResult;
    move_wire_segment(options: SchematicMoveWireSegmentParams): CommandResult;
    paste(options: SchematicPasteParams): CommandResult;
    place_net_label(options: SchematicPlaceNetLabelParams): CommandResult;
    place_part(options: SchematicPlacePartParams): CommandResult;
    place_resistor(options: SchematicPlaceResistorParams): CommandResult;
    place_sheet(options: SchematicPlaceSheetParams): CommandResult;
    place_symbol(options: SchematicPlaceSymbolParams): CommandResult;
    place_text(options: SchematicPlaceTextParams): CommandResult;
    place_unit(options: SchematicPlaceUnitParams): CommandResult;
    prepare_text_paste(options: SchematicPrepareTextPasteParams): CommandResult;
    preview_split_sheet(options: SchematicPreviewSplitSheetParams): CommandResult;
    preview_wire_cleanup(options: SchematicPreviewWireCleanupParams): CommandResult;
    remove_sheet(options: SchematicRemoveSheetParams): CommandResult;
    resize_sheet(options: SchematicResizeSheetParams): CommandResult;
    rotate_symbol(options: SchematicRotateSymbolParams): CommandResult;
    run_erc(): CommandResult;
    set_net_label(options: SchematicSetNetLabelParams): CommandResult;
    set_no_connect(options: SchematicSetNoConnectParams): CommandResult;
    set_symbol_fields(options: SchematicSetSymbolFieldsParams): CommandResult;
    set_text(options: SchematicSetTextParams): CommandResult;
    slice_wire(options: SchematicSliceWireParams): CommandResult;
    split_sheet(options: SchematicSplitSheetParams): CommandResult;
}

/** Project commands in the `sheet` namespace. */
interface SheetNamespace {
    create(options: SheetCreateParams): CommandResult;
    delete(options: SheetDeleteParams): CommandResult;
    rename(options: SheetRenameParams): CommandResult;
    set_page(options: SheetSetPageParams): CommandResult;
    set_template(options: SheetSetTemplateParams): CommandResult;
}

/** Project commands in the `template` namespace. */
interface TemplateNamespace {
    list(): CommandResult;
}

/** Live-editor window commands in the `ui` namespace (scope: `window`). */
interface UiNamespace {
    at(options: UiAtParams): CommandResult;
    cancel(): CommandResult;
    click(options: UiClickParams): CommandResult;
    drag(options: UiDragParams): CommandResult;
    handles(options: UiHandlesParams): CommandResult;
    inspect(): CommandResult;
    key(options: UiKeyParams): CommandResult;
    move(options: UiMoveParams): CommandResult;
    project(options: UiProjectParams): CommandResult;
    resize(options: UiResizeParams): CommandResult;
    screenshot(options: UiScreenshotParams): CommandResult;
    scroll(options: UiScrollParams): CommandResult;
    text(options: UiTextParams): CommandResult;
    window(options: UiWindowParams): CommandResult;
}

/** Live-editor window commands in the `view` namespace (scope: `window`). */
interface ViewNamespace {
    center(options: ViewCenterParams): CommandResult;
    close(options: ViewCloseParams): CommandResult;
    detach(options: ViewDetachParams): CommandResult;
    dock(options: ViewDockParams): CommandResult;
    fit(options: ViewFitParams): CommandResult;
    focus(options: ViewFocusParams): CommandResult;
    highlight_net(options: ViewHighlightNetParams): CommandResult;
    locate_track(options: ViewLocateTrackParams): CommandResult;
    navigate_layer(options: ViewNavigateLayerParams): CommandResult;
    open_beside(options: ViewOpenBesideParams): CommandResult;
    open_sheet(options: ViewOpenSheetParams): CommandResult;
    open_window(options: ViewOpenWindowParams): CommandResult;
    reorder(options: ViewReorderParams): CommandResult;
    select(options: ViewSelectParams): CommandResult;
    select_footprints(options: ViewSelectFootprintsParams): CommandResult;
    select_inspection(options: ViewSelectInspectionParams): CommandResult;
    set_board_flipped(options: ViewSetBoardFlippedParams): CommandResult;
    set_grid(options: ViewSetGridParams): CommandResult;
    set_layer(options: ViewSetLayerParams): CommandResult;
    set_layer_color(options: ViewSetLayerColorParams): CommandResult;
    set_layer_visibility(options: ViewSetLayerVisibilityParams): CommandResult;
    set_net_color(options: ViewSetNetColorParams): CommandResult;
    set_net_colors_visibility(options: ViewSetNetColorsVisibilityParams): CommandResult;
    set_net_names_visibility(options: ViewSetNetNamesVisibilityParams): CommandResult;
    set_panel_position(options: ViewSetPanelPositionParams): CommandResult;
    set_ratsnest_visibility(options: ViewSetRatsnestVisibilityParams): CommandResult;
    set_render_card(options: ViewSetRenderCardParams): CommandResult;
    set_render_orientation(options: ViewSetRenderOrientationParams): CommandResult;
    set_render_visibility(options: ViewSetRenderVisibilityParams): CommandResult;
    set_selection_filters(options: ViewSetSelectionFiltersParams): CommandResult;
    set_workspace(options: ViewSetWorkspaceParams): CommandResult;
    split(options: ViewSplitParams): CommandResult;
    zoom(options: ViewZoomParams): CommandResult;
    zoom_to_selection(options: ViewZoomToSelectionParams): CommandResult;
}

/** Live-editor window commands in the `window` namespace (scope: `window`). */
interface WindowNamespace {
    close(options: WindowCloseParams): CommandResult;
    set_catalog_mode(options: WindowSetCatalogModeParams): CommandResult;
    set_panel(options: WindowSetPanelParams): CommandResult;
    set_ribbon_tab(options: WindowSetRibbonTabParams): CommandResult;
}

declare const annotate: AnnotateNamespace;
declare const app: AppNamespace;
declare const arrangement: ArrangementNamespace;
declare const edit: EditNamespace;
declare const electrical_intent: ElectricalIntentNamespace;
declare const file: FileNamespace;
declare const library: LibraryNamespace;
declare const net_classes: NetClassesNamespace;
declare const nets: NetsNamespace;
declare const parameter: ParameterNamespace;
declare const part: PartNamespace;
declare const part_groups: PartGroupsNamespace;
declare const part_instances: PartInstancesNamespace;
declare const pcb: PcbNamespace;
declare const project: ProjectNamespace;
declare const schematic: SchematicNamespace;
declare const sheet: SheetNamespace;
declare const template: TemplateNamespace;
declare const ui: UiNamespace;
declare const view: ViewNamespace;
declare const window: WindowNamespace;
