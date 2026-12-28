//! Shared catalog and ordered transaction planner for board net branches.
use super::{APPLY, CREATE, INSPECT, MAX_BRANCHES, MAX_PADS, NetBranch, REMOVE, Refusal, UPDATE, membership::Membership, track};
use crate::{BOARD, Command, CommandError, EXPECTED_REVISION, Param, ParamKind, Project, board::view::BoardTarget};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use uuid::Uuid;

const MAX_OPERATIONS: usize = 256;
const DRY: Param = Param { name: "dry_run", required: false, kind: ParamKind::Flag, summary: "Validate and preview without publishing" };
const ID: Param = Param { name: "id", required: true, kind: ParamKind::ClassId, summary: "Stable branch UUID returned by create or inspect" };

/// Use the same field vocabulary for single edits and operations within apply.
const fn field(name: &'static str, required: bool, summary: &'static str) -> Param {
    Param { name, required, summary, kind: ParamKind::NetBranch(name) }
}
const NAME: Param = field("name", true, "Trimmed branch name, 1–200 characters");
const NET: Param = field("net", true, "Persistent UUID of the electrical net on this board");
const PADS: Param = field("pads", true, "Two to 256 distinct footprint and pad addresses on that net");
const WIDTH: Param = field("preferred_width_nm", false, "Preferred track width in nm");
const MIN_WIDTH: Param = field("min_width_nm", false, "Minimum track width in nm");
const MAX_WIDTH: Param = field("max_width_nm", false, "Maximum track width in nm");
const DIAMETER: Param = field("preferred_via_diameter_nm", false, "Preferred via diameter in nm");
const DRILL: Param = field("preferred_via_drill_nm", false, "Preferred via drill in nm");
const MIN_DIAMETER: Param = field("min_via_diameter_nm", false, "Minimum via diameter in nm");
const MIN_DRILL: Param = field("min_via_drill_nm", false, "Minimum via drill in nm");
const COUNT: Param = field("min_via_count", false, "Minimum parallel via count");
const CURRENT: Param = field("current_a", false, "Positive exact decimal amperes");
const RISE: Param = field("temp_rise_k", false, "Positive exact decimal kelvin; no assumed rise");
const NOTE: Param = field("note", false, "Optional note of at most 500 characters");
const ORIGIN: Param = field("origin", false, "Provenance only");

pub(crate) const COMMANDS: [Command; 5] = [
    Command {
        id: CREATE,
        title: "Create Net Branch",
        summary: "Create sizing or current intent for pads on one net. Does not alter electrical connectivity.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            DRY,
            NAME,
            NET,
            PADS,
            WIDTH,
            MIN_WIDTH,
            MAX_WIDTH,
            DIAMETER,
            DRILL,
            MIN_DIAMETER,
            MIN_DRILL,
            COUNT,
            CURRENT,
            RISE,
            NOTE,
            ORIGIN,
        ],
    },
    Command {
        id: UPDATE,
        title: "Update Net Branch",
        summary: "Replace a branch's authored fields and confirm membership. Refreshes its split watermark.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            DRY,
            ID,
            NAME,
            NET,
            PADS,
            WIDTH,
            MIN_WIDTH,
            MAX_WIDTH,
            DIAMETER,
            DRILL,
            MIN_DIAMETER,
            MIN_DRILL,
            COUNT,
            CURRENT,
            RISE,
            NOTE,
            ORIGIN,
        ],
    },
    Command {
        id: REMOVE,
        title: "Remove Net Branch",
        summary: "Remove a net branch without changing copper or nets. Leaves all tracks, vias and connectivity intact.",
        params: &[BOARD, EXPECTED_REVISION, DRY, ID],
    },
    Command {
        id: INSPECT,
        title: "Inspect Net Branches",
        summary: "Inspect branch intent, live pads and review reasons. Read-only snapshot of a board.",
        params: &[
            BOARD,
            Param { required: false, ..NET },
            Param {
                name: "include_uncovered_pads",
                required: false,
                kind: ParamKind::Flag,
                summary: "Also list pads on persistent nets outside their branches",
            },
            Param {
                name: "resolve",
                required: false,
                kind: ParamKind::Flag,
                summary: "Also compute effective per-layer widths, via sizes, derivations and conflicts",
            },
        ],
    },
    Command {
        id: APPLY,
        title: "Apply Net Branch Edits",
        summary: "Preview or commit ordered branch edits in one Undo step. Supports create, update and remove across nets.",
        params: &[BOARD, EXPECTED_REVISION, DRY, field("operations", true, "One to 256 ordered create, update or remove operations")],
    },
];

/// Derive each closed operation from its single-command parameter list, excluding the envelope.
fn operation_schema(op: &str, command: &Command) -> Value {
    let mut properties = Map::from_iter([("op".to_owned(), json!({"const":op}))]);
    let mut required = vec!["op"];
    for p in command.params {
        if matches!(p.name, "board" | "expected_revision" | "dry_run") {
            continue;
        }
        properties.insert(p.name.to_owned(), p.kind.schema());
        if p.required {
            required.push(p.name);
        }
    }
    json!({"type":"object","additionalProperties":false,"properties":properties,"required":required})
}

/// JSON contract of each branch parameter, including nested operations and pad references.
pub(crate) fn field_schema(name: &str) -> Value {
    let integer = |minimum: i64, maximum: i64| json!({"type":"integer","minimum":minimum,"maximum":maximum});
    match name {
        "name" => json!({"type":"string","minLength":1,"maxLength":200}),
        "net" => json!({"type":"string","format":"uuid"}),
        "pads" => {
            json!({"type":"array","minItems":2,"maxItems":MAX_PADS,"uniqueItems":true,"items":{"type":"object","additionalProperties":false,"required":["footprint","pad"],"properties":{"footprint":{"type":"string","pattern":"^footprint-[1-9][0-9]*$"},"pad":{"type":"string","minLength":1}}}})
        }
        "min_via_count" => integer(1, 64),
        "min_via_diameter_nm" | "preferred_via_diameter_nm" => integer(track::MIN_VIA_DRILL_NM + 1, track::MAX_VIA_DIAMETER_NM),
        "min_via_drill_nm" | "preferred_via_drill_nm" => integer(track::MIN_VIA_DRILL_NM, track::MAX_VIA_DIAMETER_NM - 1),
        "current_a" | "temp_rise_k" => json!({"type":"string","pattern":"^(?:[1-9][0-9]*|(?:0|[1-9][0-9]*)\\.[0-9]*[1-9])$"}),
        "note" => json!({"type":"string","maxLength":500}),
        "origin" => json!({"type":"string","enum":["user","agent","import"]}),
        "operations" => {
            json!({"type":"array","minItems":1,"maxItems":MAX_OPERATIONS,"items":{"oneOf":[operation_schema("create",&COMMANDS[0]),operation_schema("update",&COMMANDS[1]),operation_schema("remove",&COMMANDS[2])]}})
        }
        _ => integer(track::MIN_WIDTH_NM, track::MAX_WIDTH_NM),
    }
}

/// Cheap envelope checks. The worker performs semantic checks and returns precise refusal codes.
pub(crate) fn validate_field(name: &str, value: &Value) -> Result<(), &'static str> {
    let valid = match name {
        "operations" => value.as_array().is_some_and(|rows| (1..=MAX_OPERATIONS).contains(&rows.len()) && rows.iter().all(Value::is_object)),
        "pads" => value.is_array(),
        "net" => value.as_str().is_some_and(|s| Uuid::parse_str(s).is_ok_and(|id| !id.is_nil())),
        "name" | "current_a" | "temp_rise_k" | "note" | "origin" => value.is_string(),
        _ => value.is_i64(),
    };
    valid.then_some(()).ok_or("invalid net branch parameter type, UUID or operation count")
}

/// One operation is interpreted against earlier results, never against partially published state.
fn edit(
    view: crate::board::view::BoardView<'_>,
    live: &Membership,
    rows: &mut Vec<NetBranch>,
    op: &str,
    mut fields: Map<String, Value>,
    fresh: Option<Uuid>,
) -> Result<NetBranch, Refusal> {
    let (id, revision) = match op {
        "create" => {
            if fields.contains_key("id") {
                return Err(Refusal::InvalidOperation);
            }
            if rows.len() >= MAX_BRANCHES {
                return Err(Refusal::TooManyBranches);
            }
            (fresh.ok_or(Refusal::InvalidRecord)?, 1)
        }
        "update" | "remove" => {
            let id = fields.remove("id").and_then(|v| serde_json::from_value::<Uuid>(v).ok()).ok_or(Refusal::InvalidOperation)?;
            let index = rows.binary_search_by_key(&id, |row| row.id).map_err(|_| Refusal::UnknownBranch)?;
            if op == "remove" {
                if !fields.is_empty() {
                    return Err(Refusal::InvalidOperation);
                }
                return Ok(rows.remove(index));
            }
            (id, rows[index].revision.checked_add(1).ok_or(Refusal::RevisionOverflow)?)
        }
        _ => return Err(Refusal::InvalidOperation),
    };
    if fields.contains_key("revision") || fields.contains_key("net_splits_seen") {
        return Err(Refusal::InvalidOperation);
    }
    fields.insert("id".into(), json!(id));
    fields.insert("revision".into(), json!(revision));
    if fields.get("pads").and_then(Value::as_array).is_some_and(|pads| pads.len() > MAX_PADS) {
        return Err(Refusal::TooManyPads);
    }
    let mut row: NetBranch = serde_json::from_value(Value::Object(fields)).map_err(|_| Refusal::InvalidRecord)?;
    row.pads.sort_unstable();
    row.validate()?;
    live.confirm(view, &mut row)?;
    match rows.binary_search_by_key(&id, |item| item.id) {
        Ok(i) if op == "update" => rows[i] = row.clone(),
        Err(i) if op == "create" => rows.insert(i, row.clone()),
        _ => return Err(Refusal::InvalidRecord),
    }
    Ok(row)
}

/// Build a private candidate and ordered canonical previews. On failure the candidate is dropped;
/// successful plans still need the shared size check and a current snapshot before publication.
pub(crate) fn plan(project: &Project, target: BoardTarget, command: &str, params: &Value) -> Result<(Option<Project>, Value), CommandError> {
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let live = Membership::new(view);
    let mut rows = (*project.board.net_branches).clone();
    let mut previews = Vec::new();
    let mut resolved_rows: Vec<(usize, Option<NetBranch>)> = Vec::new();
    let operations = if command == APPLY {
        params["operations"].as_array().ok_or_else(|| CommandError::InvalidParams("Expected operations".into()))?.as_slice()
    } else {
        std::slice::from_ref(params)
    };
    for (index, input) in operations.iter().enumerate() {
        let mut fields = input.as_object().cloned().ok_or_else(|| CommandError::InvalidParams("Expected an operation object".into()))?;
        let op = if command == APPLY {
            fields.remove("op");
            input["op"].as_str().unwrap_or_default()
        } else {
            for key in ["board", "expected_revision", "dry_run"] {
                fields.remove(key);
            }
            match command {
                CREATE => "create",
                UPDATE => "update",
                REMOVE => "remove",
                _ => "",
            }
        };
        let fresh = (op == "create").then(crate::fresh_id).transpose()?;
        let branch =
            edit(view, &live, &mut rows, op, fields, fresh).map_err(|reason| CommandError::BranchRefused { index, reason: reason.code() })?;
        resolved_rows.push((index, (op != "remove").then(|| branch.clone())));
        previews.push(json!({"index":index,"op":op,"id":branch.id,"revision":branch.revision,"net_branch":branch}));
    }
    let candidate = (rows != *project.board.net_branches).then(|| {
        let mut next = project.clone();
        Arc::make_mut(&mut next.board).net_branches = Arc::new(rows);
        next
    });
    if command == APPLY && params["dry_run"] == true {
        let preview_project = candidate.as_ref().unwrap_or(project);
        if let Some(preview_view) = preview_project.board_view(target) {
            for (index, branch) in resolved_rows {
                if let Some(branch) = branch {
                    let resolution = super::resolve::resolve_branch_with_reasons(preview_view, &branch, Vec::new(), branch.net_splits_seen);
                    previews[index]["resolution"] = json!(resolution);
                }
            }
        }
    }
    let result = if command == APPLY {
        Value::Object(Map::from_iter([("operations".into(), Value::Array(previews))]))
    } else {
        let preview = &previews[0];
        json!({"id":preview["id"],"branch_revision":preview["revision"],"net_branch":preview["net_branch"]})
    };
    Ok((candidate, result))
}
