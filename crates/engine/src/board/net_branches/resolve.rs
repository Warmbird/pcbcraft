//! Snapshot-based Net Branch sizing resolution and contact-aware branch queries.
//!
//! Resolves per-layer track widths, via dimensions, conservative parallel via counts,
//! provenance, conflicts and warnings purely from an immutable board snapshot. Never
//! mutates electrical membership, never persists branch IDs on tracks or vias, and
//! never overrides net-scoped clearances.

use super::{
    NetBranch, PadRef,
    membership::{Membership, local_ids, split_counts},
};
use crate::{
    CommandError, Project,
    board::{
        Pad,
        arc::geometry::ArcGeometry,
        clearance::index::Tree as BoundsIndex,
        fill::cache::Observation as FillObservation,
        geometry::Contour,
        power::{
            self, CopperClass, IPC2221_K_INNER, IPC2221_K_OUTER,
            voltage_drop::VIA_PLATING_RANGE_NM,
        },
        route_length::signal_path::persistent_nets,
        setup::{LayerPurpose, ThicknessBasis},
        track,
        view::BoardView,
    },
    design_rules::{self, Level, Mode, Rule},
    net_classes::{self, Property},
    nets::{State, intent::ExactDecimal},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use uuid::Uuid;

const IPC2221_FORMULA: &str = "I = k * temp_rise_k^0.44 * area_mil2^0.725";

/// Health status of a stored branch after rechecking live board membership and split lineage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchHealth {
    Active,
    NeedsReview,
}

/// Non-fatal diagnostic returned when a branch is excluded or lacks required derivation inputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BranchWarning {
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<Uuid>,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<Value>,
}

/// Explicit infeasibility or preference conflict on a branch dimension.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BranchConflict {
    pub code: String,
    pub properties: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<Uuid>,
    pub message: String,
}

/// Provenance of one resolved dimension along the unified ladder
/// `Project < Board < NetClass < Net < Branch`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DimensionProvenance {
    pub level: Level,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    pub value_nm: i64,
}

/// Where the copper thickness used for IPC-2221A derivation came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CopperThicknessSource {
    Finished {
        #[serde(skip_serializing_if = "Option::is_none")]
        basis: Option<ThicknessBasis>,
    },
    BaseFoil,
}

/// Where the temperature rise used for IPC-2221A derivation came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TempRiseSource {
    Branch,
    Net,
    NetClass,
}

/// IPC-2221A Figure 6-4 minimum width derivation for one copper layer.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LayerWidthDerivation {
    pub formula: &'static str,
    pub current_a: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_rise_k: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_rise_source: Option<TempRiseSource>,
    pub copper_class: &'static str,
    pub ipc2221_k: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copper_thickness_nm: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copper_thickness_source: Option<CopperThicknessSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub derived_min_width_nm: Option<i64>,
    pub incomplete_intent: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_inputs: Vec<&'static str>,
}

/// Resolved width bounds, preferred width, provenance and optional IPC-2221A derivation
/// for one copper layer.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LayerWidthResolution {
    pub layer: Uuid,
    pub layer_name: String,
    pub copper_class: &'static str,
    pub min_width_nm: i64,
    pub preferred_width_nm: Option<i64>,
    pub max_width_nm: i64,
    pub min_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_provenance: Option<DimensionProvenance>,
    pub max_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub derivation: Option<LayerWidthDerivation>,
}

/// Conservative parallel via count derivation using pessimistic 20 um barrel plating.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ViaCountDerivation {
    pub current_a: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_rise_k: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_rise_source: Option<TempRiseSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drill_nm: Option<i64>,
    pub barrel_wall_nm: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pessimistic_capacity_a: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub derived_min_via_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explicit_min_via_count: Option<u16>,
    pub incomplete_intent: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_inputs: Vec<&'static str>,
}

/// Resolved via dimensions, annular ring floor, parallel via count and provenance.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ViaResolution {
    pub min_diameter_nm: i64,
    pub preferred_diameter_nm: Option<i64>,
    pub max_diameter_nm: i64,
    pub min_drill_nm: i64,
    pub preferred_drill_nm: Option<i64>,
    pub max_drill_nm: i64,
    pub min_annular_ring_nm: i64,
    pub min_via_count: u32,
    pub min_diameter_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_diameter_provenance: Option<DimensionProvenance>,
    pub max_diameter_provenance: DimensionProvenance,
    pub min_drill_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_drill_provenance: Option<DimensionProvenance>,
    pub max_drill_provenance: DimensionProvenance,
    pub min_annular_ring_provenance: DimensionProvenance,
    pub min_via_count_provenance: DimensionProvenance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count_derivation: Option<ViaCountDerivation>,
}

/// Complete snapshot resolution of one Net Branch.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BranchResolution {
    pub branch_id: Uuid,
    pub revision: u32,
    pub name: String,
    pub net: Uuid,
    pub health: BranchHealth,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub review_reasons: Vec<Value>,
    /// Net-scoped clearance minimum; branches never override clearances.
    pub clearance_nm: i64,
    pub clearance_level: Level,
    pub layers: Vec<LayerWidthResolution>,
    pub via: ViaResolution,
    pub conflicts: Vec<BranchConflict>,
    pub warnings: Vec<BranchWarning>,
    pub feasible: bool,
}

/// Classification of an offered candidate branch at a pad or copper contact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateStatus {
    /// Active branch at a pad or pad-pair query.
    PadCandidate,
    /// Unfinished branch (members both on and off the contacted component) compatible with the copper.
    UnfinishedCompatible,
    /// Completed branch (all members on the contacted component) compatible with the copper.
    CompletedCompatible,
    /// Offered branch whose minimum width exceeds the contacted track's width; kept for deliberate promotion.
    BelowMinimum,
}

/// One active branch candidate ordered for selection or deliberate promotion.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BranchCandidate {
    pub branch_id: Uuid,
    pub revision: u32,
    pub name: String,
    pub net: Uuid,
    pub status: CandidateStatus,
    pub effective_preferred_width_nm: Option<i64>,
    pub effective_min_width_nm: i64,
    pub resolution: BranchResolution,
}

/// Whether automatic resolution selected a Net Branch or stayed on Net Default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SelectedSource {
    NetDefault,
    Branch { branch_id: Uuid, revision: u32, name: String },
}

/// Contact-aware query result returning ordered candidates, automatic selection and warnings.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BranchQueryResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<Uuid>,
    pub selected_source: SelectedSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<BranchResolution>,
    pub candidates: Vec<BranchCandidate>,
    pub warnings: Vec<BranchWarning>,
    pub fast_path: bool,
}

/// Stackup facts needed for per-layer IPC-2221A inversion.
struct LayerFact {
    id: Uuid,
    name: String,
    class: CopperClass,
    thickness: Option<(i64, CopperThicknessSource)>,
}

fn collect_layer_facts(view: BoardView<'_>, layer_filter: Option<Uuid>) -> Vec<LayerFact> {
    let mut facts = Vec::new();
    let Some(setup) = view.setup() else {
        return facts;
    };
    let names: BTreeMap<Uuid, String> =
        setup.layers().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| (layer.id, layer.name.clone())).collect();
    let stack: Vec<_> = setup.copper_stack().collect();
    let first = stack.first().map(|c| c.layer);
    let last = stack.last().map(|c| c.layer);
    for stratum in stack {
        if let Some(target) = layer_filter {
            if stratum.layer != target {
                continue;
            }
        }
        let class = if Some(stratum.layer) == first || Some(stratum.layer) == last {
            CopperClass::Outer
        } else {
            CopperClass::Inner
        };
        let thickness = stratum
            .finished
            .filter(|f| f.thickness_nm > 0)
            .map(|f| (f.thickness_nm, CopperThicknessSource::Finished { basis: f.basis }))
            .or_else(|| {
                stratum
                    .base_copper
                    .and_then(|base| base.thickness_nm)
                    .filter(|&t| t > 0)
                    .map(|t| (t, CopperThicknessSource::BaseFoil))
            });
        let name = names.get(&stratum.layer).cloned().unwrap_or_else(|| stratum.layer.to_string());
        facts.push(LayerFact { id: stratum.layer, name, class, thickness });
    }
    facts
}

/// Resolve authored temperature rise from branch, falling back to authored net or net-class rise only.
/// Never assumes a default temperature rise such as 10 K.
fn resolve_temp_rise(project: &Project, branch: &NetBranch) -> Option<(ExactDecimal, TempRiseSource)> {
    if let Some(rise) = branch.temp_rise_k.clone() {
        return Some((rise, TempRiseSource::Branch));
    }
    // Current-intent rise on net or net class is not yet authored in IntentV1;
    // return None rather than inventing a fallback constant.
    let _ = project;
    None
}

/// Matching enabled design rules at Project/Board/Class/Net for one board and persistent net.
fn matching_design_rules<'a>(project: &'a Project, board: Uuid, net: Uuid, classes: &BTreeSet<Uuid>, mode: Mode) -> Vec<&'a Rule> {
    project
        .design_rules()
        .iter()
        .map(std::sync::Arc::as_ref)
        .filter(|rule| {
            let enabled = match mode {
                Mode::Live => rule.enabled.live,
                Mode::Full => rule.enabled.full,
            };
            enabled
                && rule.scope.boards.as_ref().is_none_or(|ids| ids.contains(&board))
                && rule.scope.nets.as_ref().is_none_or(|ids| ids.contains(&net))
                && rule.scope.net_classes.as_ref().is_none_or(|ids| ids.iter().any(|id| classes.contains(id)))
        })
        .collect()
}

/// Pick the tightest minimum bound across baseline, net classes, design rules and physical floor.
/// Hard limits only tighten; equal values keep the higher-specificity provenance.
fn strictest_min(
    property: Property,
    physical_floor: i64,
    baseline_value: i64,
    baseline_rule: Option<Uuid>,
    class_res: &net_classes::Resolution,
    design_rules: &[&Rule],
) -> DimensionProvenance {
    let mut best = DimensionProvenance {
        level: Level::Project,
        source: "fabrication_floor".into(),
        rule_id: None,
        revision: None,
        value_nm: physical_floor,
    };
    let mut offer = |cand: DimensionProvenance| {
        if cand.value_nm > best.value_nm || (cand.value_nm == best.value_nm && cand.level >= best.level) {
            best = cand;
        }
    };
    offer(DimensionProvenance {
        level: Level::Board,
        source: if baseline_rule.is_some() { "board_rule".into() } else { "builtin_default".into() },
        rule_id: baseline_rule,
        revision: None,
        value_nm: baseline_value,
    });
    if let Some(contribs) = class_res.contributions.get(&property) {
        for c in contribs {
            if let net_classes::Source::Class { rule, revision } = c.source {
                offer(DimensionProvenance {
                    level: Level::Class,
                    source: "net_class".into(),
                    rule_id: Some(rule),
                    revision: Some(revision),
                    value_nm: c.value_nm,
                });
            }
        }
    }
    for &rule in design_rules {
        if rule.kind == property {
            offer(DimensionProvenance {
                level: rule.scope.level(),
                source: "design_rule".into(),
                rule_id: Some(rule.id),
                revision: Some(rule.revision),
                value_nm: rule.value_nm,
            });
        }
    }
    best
}

/// Pick the tightest maximum bound across baseline, net classes, design rules and physical ceiling.
fn strictest_max(
    property: Property,
    physical_ceiling: i64,
    baseline_value: Option<i64>,
    baseline_rule: Option<Uuid>,
    class_res: &net_classes::Resolution,
    design_rules: &[&Rule],
) -> DimensionProvenance {
    let mut best = DimensionProvenance {
        level: Level::Project,
        source: "fabrication_ceiling".into(),
        rule_id: None,
        revision: None,
        value_nm: physical_ceiling,
    };
    let mut offer = |cand: DimensionProvenance| {
        if cand.value_nm < best.value_nm || (cand.value_nm == best.value_nm && cand.level >= best.level) {
            best = cand;
        }
    };
    if let Some(value) = baseline_value {
        offer(DimensionProvenance {
            level: Level::Board,
            source: if baseline_rule.is_some() { "board_rule".into() } else { "builtin_default".into() },
            rule_id: baseline_rule,
            revision: None,
            value_nm: value,
        });
    }
    if let Some(contribs) = class_res.contributions.get(&property) {
        for c in contribs {
            if let net_classes::Source::Class { rule, revision } = c.source {
                offer(DimensionProvenance {
                    level: Level::Class,
                    source: "net_class".into(),
                    rule_id: Some(rule),
                    revision: Some(revision),
                    value_nm: c.value_nm,
                });
            }
        }
    }
    for &rule in design_rules {
        if rule.kind == property {
            offer(DimensionProvenance {
                level: rule.scope.level(),
                source: "design_rule".into(),
                rule_id: Some(rule.id),
                revision: Some(rule.revision),
                value_nm: rule.value_nm,
            });
        }
    }
    best
}

enum InheritedPreference {
    Resolved(DimensionProvenance),
    Conflict(&'static str),
}

/// Resolve inherited preference along `Project < Board < NetClass < Net`, preserving
/// equal-rank conflicts among net classes or equal-rank design rules.
fn inherited_preference(
    property: Property,
    baseline_value: i64,
    baseline_rule: Option<Uuid>,
    class_res: &net_classes::Resolution,
    design_rules: &[&Rule],
) -> InheritedPreference {
    let mut top_rules: Vec<&Rule> = Vec::new();
    for &rule in design_rules {
        if rule.kind != property {
            continue;
        }
        let rank = (rule.scope.level(), rule.priority);
        if let Some(first) = top_rules.first() {
            match rank.cmp(&(first.scope.level(), first.priority)) {
                std::cmp::Ordering::Less => continue,
                std::cmp::Ordering::Greater => top_rules.clear(),
                std::cmp::Ordering::Equal => {}
            }
        }
        top_rules.push(rule);
    }

    let dr_level = top_rules.first().map(|r| r.scope.level());
    let dr_agreed = if top_rules.is_empty() {
        None
    } else if top_rules.iter().all(|r| r.value_nm == top_rules[0].value_nm) {
        Some(Ok(DimensionProvenance {
            level: top_rules[0].scope.level(),
            source: "design_rule".into(),
            rule_id: Some(top_rules[0].id),
            revision: Some(top_rules[0].revision),
            value_nm: top_rules[0].value_nm,
        }))
    } else {
        Some(Err("Equally ranked design-rule preferences disagree."))
    };

    // Level::Net design rule beats NetClass and Board.
    if dr_level == Some(Level::Net) {
        return match dr_agreed.unwrap() {
            Ok(prov) => InheritedPreference::Resolved(prov),
            Err(msg) => InheritedPreference::Conflict(msg),
        };
    }

    // Collect class-level contributions from net classes.
    let class_contribs: Vec<_> = class_res
        .contributions
        .get(&property)
        .into_iter()
        .flatten()
        .filter_map(|c| match c.source {
            net_classes::Source::Class { rule, revision } => Some((rule, revision, c.value_nm)),
            _ => None,
        })
        .collect();
    let has_class = !class_contribs.is_empty();

    if has_class || dr_level == Some(Level::Class) {
        let mut agreed_val: Option<DimensionProvenance> = None;
        for (rule, revision, value_nm) in class_contribs {
            if let Some(prev) = &agreed_val {
                if prev.value_nm != value_nm {
                    return InheritedPreference::Conflict("Equal-precedence net-class preferences disagree.");
                }
            } else {
                agreed_val = Some(DimensionProvenance {
                    level: Level::Class,
                    source: "net_class".into(),
                    rule_id: Some(rule),
                    revision: Some(revision),
                    value_nm,
                });
            }
        }
        if dr_level == Some(Level::Class) {
            match dr_agreed.unwrap() {
                Err(msg) => return InheritedPreference::Conflict(msg),
                Ok(prov) => {
                    if let Some(prev) = &agreed_val {
                        if prev.value_nm != prov.value_nm {
                            return InheritedPreference::Conflict("Equal-rank class preferences disagree.");
                        }
                    } else {
                        agreed_val = Some(prov);
                    }
                }
            }
        }
        if let Some(prov) = agreed_val {
            return InheritedPreference::Resolved(prov);
        }
    }

    if dr_level == Some(Level::Board) {
        return match dr_agreed.unwrap() {
            Ok(prov) => InheritedPreference::Resolved(prov),
            Err(msg) => InheritedPreference::Conflict(msg),
        };
    }

    // Board baseline (explicit board rule or builtin default) outranks Project-level fallback
    // when the board has an explicit rule; otherwise Project-level design rule applies if present.
    if baseline_rule.is_some() {
        return InheritedPreference::Resolved(DimensionProvenance {
            level: Level::Board,
            source: "board_rule".into(),
            rule_id: baseline_rule,
            revision: None,
            value_nm: baseline_value,
        });
    }
    if dr_level == Some(Level::Project) {
        return match dr_agreed.unwrap() {
            Ok(prov) => InheritedPreference::Resolved(prov),
            Err(msg) => InheritedPreference::Conflict(msg),
        };
    }

    InheritedPreference::Resolved(DimensionProvenance {
        level: Level::Board,
        source: "builtin_default".into(),
        rule_id: None,
        revision: None,
        value_nm: baseline_value,
    })
}

/// Resolve one branch given pre-checked review reasons and an optional copper layer filter.
pub(super) fn resolve_branch_with_reasons(
    view: BoardView<'_>,
    branch: &NetBranch,
    review_reasons: Vec<Value>,
    layer_filter: Option<Uuid>,
) -> BranchResolution {
    resolve_branch_inner(view, branch, review_reasons, layer_filter, Mode::Live)
}

/// Resolve one branch under an explicit design-rule evaluation mode (`Live` or `Full`).
pub(crate) fn resolve_branch_with_mode(
    view: BoardView<'_>,
    branch: &NetBranch,
    layer_filter: Option<Uuid>,
    mode: Mode,
) -> BranchResolution {
    let reasons = check_branch_review_reasons(view, branch);
    resolve_branch_inner(view, branch, reasons, layer_filter, mode)
}

/// Resolve one stored branch by UUID on `view`.
pub fn resolve_branch(view: BoardView<'_>, branch_id: Uuid, layer: Option<Uuid>) -> Result<BranchResolution, CommandError> {
    validate_layer(view, layer)?;
    let rows = &view.project().board.net_branches;
    let index = rows.binary_search_by_key(&branch_id, |b| b.id).map_err(|_| CommandError::NotFound("Unknown net branch.".into()))?;
    let branch = &rows[index];
    let reasons = check_branch_review_reasons(view, branch);
    Ok(resolve_branch_inner(view, branch, reasons, layer, Mode::Live))
}

fn resolve_branch_inner(
    view: BoardView<'_>,
    branch: &NetBranch,
    review_reasons: Vec<Value>,
    layer_filter: Option<Uuid>,
    mode: Mode,
) -> BranchResolution {
    let project = view.project();
    let baseline = view.effective_rules();
    let baseline_rule = project.board.rules.as_ref().map(|_| view.target.board);
    let classes_vec = view.net_class_ids(branch.net);
    let classes_set: BTreeSet<Uuid> = classes_vec.iter().copied().collect();
    let class_res = project
        .resolve_net_classes_with_rules(&classes_vec, Some(view.target), Some(&baseline))
        .unwrap_or_else(|_| net_classes::Resolution {
            classes: classes_vec.clone(),
            board: Some(view.target),
            values: BTreeMap::new(),
            contributions: BTreeMap::new(),
            conflicts: Vec::new(),
            thermal: Default::default(),
        });
    let dr = matching_design_rules(project, view.target.board, branch.net, &classes_set, mode);

    let health = if review_reasons.is_empty() { BranchHealth::Active } else { BranchHealth::NeedsReview };
    let mut warnings = Vec::new();
    if health == BranchHealth::NeedsReview {
        warnings.push(BranchWarning {
            code: "needs_review".into(),
            branch_id: Some(branch.id),
            branch_name: Some(branch.name.clone()),
            layer: None,
            message: format!("Net branch '{}' needs review and is excluded from automatic sizing.", branch.name),
            reasons: review_reasons.clone(),
        });
    }

    // Clearance is ALWAYS net-scoped (never overridden by a branch).
    let clearance_prov = strictest_min(Property::ClearanceNm, 0, baseline.values.clearance_nm, baseline_rule, &class_res, &dr);

    let mut conflicts = Vec::new();

    // Base inherited track width limits & preference (before per-layer IPC-2221A derivation).
    let base_min_width = strictest_min(
        Property::MinTrackWidthNm,
        track::MIN_WIDTH_NM,
        baseline.values.min_track_width_nm,
        baseline_rule,
        &class_res,
        &dr,
    );
    let mut base_max_width = DimensionProvenance {
        level: Level::Project,
        source: "fabrication_ceiling".into(),
        rule_id: None,
        revision: None,
        value_nm: track::MAX_WIDTH_NM,
    };
    if let Some(branch_max) = branch.max_width_nm {
        if branch_max < base_max_width.value_nm || branch_max == base_max_width.value_nm {
            base_max_width = DimensionProvenance {
                level: Level::Branch,
                source: "net_branch".into(),
                rule_id: Some(branch.id),
                revision: Some(branch.revision),
                value_nm: branch_max,
            };
        }
    }
    let inherited_width_pref = inherited_preference(
        Property::PreferredTrackWidthNm,
        baseline.values.preferred_track_width_nm,
        baseline_rule,
        &class_res,
        &dr,
    );

    let current_a_val = branch.current_a.as_ref().and_then(ExactDecimal::to_positive_f64);
    let temp_rise = resolve_temp_rise(project, branch);
    let rise_k_val = temp_rise.as_ref().and_then(|(d, _)| d.to_positive_f64());

    let layer_facts = collect_layer_facts(view, layer_filter);
    let mut layers = Vec::with_capacity(layer_facts.len());

    if layer_facts.is_empty() {
        let mut eff_min = base_min_width.clone();
        if let Some(branch_min) = branch.min_width_nm {
            if branch_min > eff_min.value_nm || (branch_min == eff_min.value_nm && Level::Branch >= eff_min.level) {
                eff_min = DimensionProvenance {
                    level: Level::Branch,
                    source: "net_branch".into(),
                    rule_id: Some(branch.id),
                    revision: Some(branch.revision),
                    value_nm: branch_min,
                };
            }
        }
        if eff_min.value_nm > base_max_width.value_nm {
            conflicts.push(BranchConflict {
                code: "infeasible_width_interval".into(),
                properties: vec!["min_track_width_nm".into(), "max_track_width_nm".into()],
                layer: None,
                message: format!(
                    "Effective minimum track width ({} nm) exceeds maximum ({} nm).",
                    eff_min.value_nm, base_max_width.value_nm
                ),
            });
        } else if let Some(branch_pref) = branch.preferred_width_nm {
            if branch_pref < eff_min.value_nm || branch_pref > base_max_width.value_nm {
                conflicts.push(BranchConflict {
                    code: "incompatible_width_preference".into(),
                    properties: vec![
                        "preferred_track_width_nm".into(),
                        "min_track_width_nm".into(),
                        "max_track_width_nm".into(),
                    ],
                    layer: None,
                    message: format!(
                        "Branch preferred width ({branch_pref} nm) lies outside effective [{}, {}] nm.",
                        eff_min.value_nm, base_max_width.value_nm
                    ),
                });
            }
        }
        if branch.current_a.is_some() {
            warnings.push(BranchWarning {
                code: "incomplete_intent".into(),
                branch_id: Some(branch.id),
                branch_name: Some(branch.name.clone()),
                layer: layer_filter,
                message: "Current-based width derivation requires board stackup copper thickness; no copper layers are configured.".into(),
                reasons: vec![json!({"missing":"board_setup"})],
            });
        }
    }

    for fact in &layer_facts {
        let mut eff_min = base_min_width.clone();
        if let Some(branch_min) = branch.min_width_nm {
            if branch_min > eff_min.value_nm || (branch_min == eff_min.value_nm && Level::Branch >= eff_min.level) {
                eff_min = DimensionProvenance {
                    level: Level::Branch,
                    source: "net_branch".into(),
                    rule_id: Some(branch.id),
                    revision: Some(branch.revision),
                    value_nm: branch_min,
                };
            }
        }

        let class_label = match fact.class {
            CopperClass::Outer => "outer",
            CopperClass::Inner => "inner",
        };
        let k_val = match fact.class {
            CopperClass::Outer => IPC2221_K_OUTER,
            CopperClass::Inner => IPC2221_K_INNER,
        };

        let derivation = branch.current_a.as_ref().map(|current_dec| {
            let mut missing = Vec::new();
            if rise_k_val.is_none() {
                missing.push("temp_rise_k");
            }
            if fact.thickness.is_none() {
                missing.push("copper_thickness_nm");
            }
            let derived = match (current_a_val, rise_k_val, fact.thickness) {
                (Some(i_a), Some(dt_k), Some((t_nm, _))) => {
                    let w = power::ipc2221_min_width_nm(i_a, t_nm, dt_k, fact.class);
                    if w.is_none() {
                        conflicts.push(BranchConflict {
                            code: "infeasible_derived_width".into(),
                            properties: vec!["min_track_width_nm".into(), "max_track_width_nm".into()],
                            layer: Some(fact.id),
                            message: format!(
                                "Derived IPC-2221A width for {} A on layer '{}' exceeds representable track width.",
                                current_dec.as_str(),
                                fact.name
                            ),
                        });
                    }
                    w
                }
                _ => None,
            };
            let incomplete_intent = !missing.is_empty();
            if incomplete_intent {
                warnings.push(BranchWarning {
                    code: "incomplete_intent".into(),
                    branch_id: Some(branch.id),
                    branch_name: Some(branch.name.clone()),
                    layer: Some(fact.id),
                    message: format!(
                        "Cannot derive IPC-2221A width on layer '{}': missing {}.",
                        fact.name,
                        missing.join(", ")
                    ),
                    reasons: missing.iter().map(|m| json!({"missing": m})).collect(),
                });
            }
            if let Some(derived_nm) = derived {
                if derived_nm > eff_min.value_nm || (derived_nm == eff_min.value_nm && Level::Branch >= eff_min.level) {
                    eff_min = DimensionProvenance {
                        level: Level::Branch,
                        source: "net_branch_ipc2221".into(),
                        rule_id: Some(branch.id),
                        revision: Some(branch.revision),
                        value_nm: derived_nm,
                    };
                }
            }
            LayerWidthDerivation {
                formula: IPC2221_FORMULA,
                current_a: current_dec.as_str().to_owned(),
                temp_rise_k: temp_rise.as_ref().map(|(d, _)| d.as_str().to_owned()),
                temp_rise_source: temp_rise.as_ref().map(|(_, s)| *s),
                copper_class: class_label,
                ipc2221_k: k_val,
                copper_thickness_nm: fact.thickness.map(|(t, _)| t),
                copper_thickness_source: fact.thickness.map(|(_, s)| s),
                derived_min_width_nm: derived,
                incomplete_intent,
                missing_inputs: missing,
            }
        });

        let eff_max = base_max_width.clone();
        let interval_ok = eff_min.value_nm <= eff_max.value_nm;
        if !interval_ok {
            conflicts.push(BranchConflict {
                code: "infeasible_width_interval".into(),
                properties: vec!["min_track_width_nm".into(), "max_track_width_nm".into()],
                layer: Some(fact.id),
                message: format!(
                    "Effective minimum track width ({} nm) exceeds maximum ({} nm) on layer '{}'.",
                    eff_min.value_nm, eff_max.value_nm, fact.name
                ),
            });
        }

        let (preferred_width_nm, preferred_provenance) = if !interval_ok {
            (None, None)
        } else if let Some(branch_pref) = branch.preferred_width_nm {
            if branch_pref < eff_min.value_nm || branch_pref > eff_max.value_nm {
                conflicts.push(BranchConflict {
                    code: "incompatible_width_preference".into(),
                    properties: vec![
                        "preferred_track_width_nm".into(),
                        "min_track_width_nm".into(),
                        "max_track_width_nm".into(),
                    ],
                    layer: Some(fact.id),
                    message: format!(
                        "Branch preferred width ({branch_pref} nm) lies outside effective [{}, {}] nm on layer '{}'.",
                        eff_min.value_nm, eff_max.value_nm, fact.name
                    ),
                });
                (None, None)
            } else {
                (
                    Some(branch_pref),
                    Some(DimensionProvenance {
                        level: Level::Branch,
                        source: "net_branch".into(),
                        rule_id: Some(branch.id),
                        revision: Some(branch.revision),
                        value_nm: branch_pref,
                    }),
                )
            }
        } else {
            // No explicit branch preferred width.
            let branch_raises_min = branch.min_width_nm.is_some() || branch.current_a.is_some();
            match &inherited_width_pref {
                InheritedPreference::Conflict(msg) => {
                    conflicts.push(BranchConflict {
                        code: "conflicting_width_preference".into(),
                        properties: vec!["preferred_track_width_nm".into()],
                        layer: Some(fact.id),
                        message: (*msg).into(),
                    });
                    (None, None)
                }
                InheritedPreference::Resolved(inh) => {
                    if branch_raises_min {
                        // With current or minimum width but no preferred width,
                        // choose max(inherited preferred, effective layer minimum), subject to ceiling.
                        if inh.value_nm >= eff_min.value_nm {
                            if inh.value_nm <= eff_max.value_nm {
                                (Some(inh.value_nm), Some(inh.clone()))
                            } else {
                                conflicts.push(BranchConflict {
                                    code: "incompatible_width_preference".into(),
                                    properties: vec!["preferred_track_width_nm".into(), "max_track_width_nm".into()],
                                    layer: Some(fact.id),
                                    message: format!(
                                        "Inherited preferred width ({} nm) exceeds branch maximum ({} nm) on layer '{}'.",
                                        inh.value_nm, eff_max.value_nm, fact.name
                                    ),
                                });
                                (None, None)
                            }
                        } else {
                            // eff_min.value_nm <= eff_max.value_nm is guaranteed here because interval_ok is true.
                            (Some(eff_min.value_nm), Some(eff_min.clone()))
                        }
                    } else if inh.value_nm < eff_min.value_nm || inh.value_nm > eff_max.value_nm {
                        conflicts.push(BranchConflict {
                            code: "incompatible_width_preference".into(),
                            properties: vec![
                                "preferred_track_width_nm".into(),
                                "min_track_width_nm".into(),
                                "max_track_width_nm".into(),
                            ],
                            layer: Some(fact.id),
                            message: format!(
                                "Inherited preferred width ({} nm) lies outside effective [{}, {}] nm on layer '{}'.",
                                inh.value_nm, eff_min.value_nm, eff_max.value_nm, fact.name
                            ),
                        });
                        (None, None)
                    } else {
                        (Some(inh.value_nm), Some(inh.clone()))
                    }
                }
            }
        };

        layers.push(LayerWidthResolution {
            layer: fact.id,
            layer_name: fact.name.clone(),
            copper_class: class_label,
            min_width_nm: eff_min.value_nm,
            preferred_width_nm,
            max_width_nm: eff_max.value_nm,
            min_provenance: eff_min,
            preferred_provenance,
            max_provenance: eff_max,
            derivation,
        });
    }

    // Via bounds & preferences.
    let mut min_via_dia = strictest_min(
        Property::MinViaDiameterNm,
        track::MIN_VIA_DRILL_NM + 1,
        baseline.values.min_via_diameter_nm,
        baseline_rule,
        &class_res,
        &dr,
    );
    if let Some(d) = branch.min_via_diameter_nm {
        if d > min_via_dia.value_nm || (d == min_via_dia.value_nm && Level::Branch >= min_via_dia.level) {
            min_via_dia = DimensionProvenance {
                level: Level::Branch,
                source: "net_branch".into(),
                rule_id: Some(branch.id),
                revision: Some(branch.revision),
                value_nm: d,
            };
        }
    }
    let max_via_dia = strictest_max(
        Property::MaxViaDiameterNm,
        track::MAX_VIA_DIAMETER_NM,
        Some(baseline.values.max_via_diameter_nm),
        baseline_rule,
        &class_res,
        &dr,
    );
    let mut min_via_drill = strictest_min(
        Property::MinViaDrillNm,
        track::MIN_VIA_DRILL_NM,
        baseline.values.min_via_drill_nm,
        baseline_rule,
        &class_res,
        &dr,
    );
    if let Some(h) = branch.min_via_drill_nm {
        if h > min_via_drill.value_nm || (h == min_via_drill.value_nm && Level::Branch >= min_via_drill.level) {
            min_via_drill = DimensionProvenance {
                level: Level::Branch,
                source: "net_branch".into(),
                rule_id: Some(branch.id),
                revision: Some(branch.revision),
                value_nm: h,
            };
        }
    }
    let max_via_drill = strictest_max(
        Property::MaxViaDrillNm,
        track::MAX_VIA_DIAMETER_NM - 1,
        Some(baseline.values.max_via_drill_nm),
        baseline_rule,
        &class_res,
        &dr,
    );
    let min_annular_ring = strictest_min(
        Property::MinAnnularRingNm,
        0,
        baseline.values.min_annular_ring_nm,
        baseline_rule,
        &class_res,
        &dr,
    );

    let ring_gap = (2 * min_annular_ring.value_nm).max(1);
    let via_dia_interval_ok = min_via_dia.value_nm <= max_via_dia.value_nm;
    let via_drill_interval_ok = min_via_drill.value_nm <= max_via_drill.value_nm;
    let via_ring_feasible = max_via_dia.value_nm - min_via_drill.value_nm >= ring_gap;

    if !via_dia_interval_ok {
        conflicts.push(BranchConflict {
            code: "infeasible_via_diameter_interval".into(),
            properties: vec!["min_via_diameter_nm".into(), "max_via_diameter_nm".into()],
            layer: None,
            message: format!(
                "Effective minimum via diameter ({} nm) exceeds maximum ({} nm).",
                min_via_dia.value_nm, max_via_dia.value_nm
            ),
        });
    }
    if !via_drill_interval_ok {
        conflicts.push(BranchConflict {
            code: "infeasible_via_drill_interval".into(),
            properties: vec!["min_via_drill_nm".into(), "max_via_drill_nm".into()],
            layer: None,
            message: format!(
                "Effective minimum via drill ({} nm) exceeds maximum ({} nm).",
                min_via_drill.value_nm, max_via_drill.value_nm
            ),
        });
    }
    if !via_ring_feasible {
        conflicts.push(BranchConflict {
            code: "infeasible_annular_ring".into(),
            properties: vec!["min_via_drill_nm".into(), "min_annular_ring_nm".into(), "max_via_diameter_nm".into()],
            layer: None,
            message: format!(
                "Maximum via diameter ({} nm) minus minimum drill ({} nm) cannot meet required annular ring ({} nm).",
                max_via_dia.value_nm, min_via_drill.value_nm, min_annular_ring.value_nm
            ),
        });
    }

    let inh_via_dia = inherited_preference(
        Property::PreferredViaDiameterNm,
        baseline.values.preferred_via_diameter_nm,
        baseline_rule,
        &class_res,
        &dr,
    );
    let inh_via_drill = inherited_preference(
        Property::PreferredViaDrillNm,
        baseline.values.preferred_via_drill_nm,
        baseline_rule,
        &class_res,
        &dr,
    );

    let (mut pref_via_dia, mut pref_via_dia_prov) = if !via_dia_interval_ok {
        (None, None)
    } else if let Some(d) = branch.preferred_via_diameter_nm {
        if d < min_via_dia.value_nm || d > max_via_dia.value_nm {
            conflicts.push(BranchConflict {
                code: "incompatible_via_diameter_preference".into(),
                properties: vec!["preferred_via_diameter_nm".into(), "min_via_diameter_nm".into(), "max_via_diameter_nm".into()],
                layer: None,
                message: format!(
                    "Branch preferred via diameter ({d} nm) lies outside effective [{}, {}] nm.",
                    min_via_dia.value_nm, max_via_dia.value_nm
                ),
            });
            (None, None)
        } else {
            (
                Some(d),
                Some(DimensionProvenance {
                    level: Level::Branch,
                    source: "net_branch".into(),
                    rule_id: Some(branch.id),
                    revision: Some(branch.revision),
                    value_nm: d,
                }),
            )
        }
    } else {
        match inh_via_dia {
            InheritedPreference::Conflict(msg) => {
                conflicts.push(BranchConflict {
                    code: "conflicting_via_diameter_preference".into(),
                    properties: vec!["preferred_via_diameter_nm".into()],
                    layer: None,
                    message: msg.into(),
                });
                (None, None)
            }
            InheritedPreference::Resolved(inh) => {
                let raised = if branch.min_via_diameter_nm.is_some() {
                    inh.value_nm.max(min_via_dia.value_nm)
                } else {
                    inh.value_nm
                };
                if raised < min_via_dia.value_nm || raised > max_via_dia.value_nm {
                    conflicts.push(BranchConflict {
                        code: "incompatible_via_diameter_preference".into(),
                        properties: vec!["preferred_via_diameter_nm".into(), "min_via_diameter_nm".into(), "max_via_diameter_nm".into()],
                        layer: None,
                        message: format!(
                            "Inherited preferred via diameter ({} nm) lies outside effective [{}, {}] nm.",
                            inh.value_nm, min_via_dia.value_nm, max_via_dia.value_nm
                        ),
                    });
                    (None, None)
                } else {
                    let prov = if raised > inh.value_nm { min_via_dia.clone() } else { inh };
                    (Some(raised), Some(prov))
                }
            }
        }
    };

    let (mut pref_via_drill, mut pref_via_drill_prov) = if !via_drill_interval_ok {
        (None, None)
    } else if let Some(h) = branch.preferred_via_drill_nm {
        if h < min_via_drill.value_nm || h > max_via_drill.value_nm {
            conflicts.push(BranchConflict {
                code: "incompatible_via_drill_preference".into(),
                properties: vec!["preferred_via_drill_nm".into(), "min_via_drill_nm".into(), "max_via_drill_nm".into()],
                layer: None,
                message: format!(
                    "Branch preferred via drill ({h} nm) lies outside effective [{}, {}] nm.",
                    min_via_drill.value_nm, max_via_drill.value_nm
                ),
            });
            (None, None)
        } else {
            (
                Some(h),
                Some(DimensionProvenance {
                    level: Level::Branch,
                    source: "net_branch".into(),
                    rule_id: Some(branch.id),
                    revision: Some(branch.revision),
                    value_nm: h,
                }),
            )
        }
    } else {
        match inh_via_drill {
            InheritedPreference::Conflict(msg) => {
                conflicts.push(BranchConflict {
                    code: "conflicting_via_drill_preference".into(),
                    properties: vec!["preferred_via_drill_nm".into()],
                    layer: None,
                    message: msg.into(),
                });
                (None, None)
            }
            InheritedPreference::Resolved(inh) => {
                let raised = if branch.min_via_drill_nm.is_some() {
                    inh.value_nm.max(min_via_drill.value_nm)
                } else {
                    inh.value_nm
                };
                if raised < min_via_drill.value_nm || raised > max_via_drill.value_nm {
                    conflicts.push(BranchConflict {
                        code: "incompatible_via_drill_preference".into(),
                        properties: vec!["preferred_via_drill_nm".into(), "min_via_drill_nm".into(), "max_via_drill_nm".into()],
                        layer: None,
                        message: format!(
                            "Inherited preferred via drill ({} nm) lies outside effective [{}, {}] nm.",
                            inh.value_nm, min_via_drill.value_nm, max_via_drill.value_nm
                        ),
                    });
                    (None, None)
                } else {
                    let prov = if raised > inh.value_nm { min_via_drill.clone() } else { inh };
                    (Some(raised), Some(prov))
                }
            }
        }
    };

    // Check annular ring consistency on resolved preferred via pair.
    if let (Some(d), Some(h)) = (pref_via_dia, pref_via_drill) {
        if d - h < ring_gap {
            conflicts.push(BranchConflict {
                code: "incompatible_via_annular_ring".into(),
                properties: vec![
                    "preferred_via_diameter_nm".into(),
                    "preferred_via_drill_nm".into(),
                    "min_annular_ring_nm".into(),
                ],
                layer: None,
                message: format!(
                    "Preferred via diameter ({d} nm) and drill ({h} nm) leave less than {} nm annular ring.",
                    min_annular_ring.value_nm
                ),
            });
            pref_via_dia = None;
            pref_via_dia_prov = None;
            pref_via_drill = None;
            pref_via_drill_prov = None;
        }
    }

    // Conservative parallel via count from pessimistic 20 um barrel capacity,
    // taking max(derived_count, explicit min_via_count).
    let effective_drill_for_count = if via_drill_interval_ok {
        pref_via_drill.or(Some(min_via_drill.value_nm))
    } else {
        None
    };

    let mut derived_via_count: Option<u32> = None;
    let count_derivation = branch.current_a.as_ref().map(|current_dec| {
        let mut missing = Vec::new();
        if rise_k_val.is_none() {
            missing.push("temp_rise_k");
        }
        if effective_drill_for_count.is_none() {
            missing.push("effective_via_drill_nm");
        }
        let incomplete_intent = !missing.is_empty();
        if incomplete_intent {
            warnings.push(BranchWarning {
                code: "incomplete_intent".into(),
                branch_id: Some(branch.id),
                branch_name: Some(branch.name.clone()),
                layer: None,
                message: format!(
                    "Cannot derive conservative parallel via count: missing {}.",
                    missing.join(", ")
                ),
                reasons: missing.iter().map(|m| json!({"missing": m})).collect(),
            });
        }
        let mut pessimistic_capacity_a = None;
        if let (Some(i_a), Some(dt_k), Some(drill_nm)) = (current_a_val, rise_k_val, effective_drill_for_count) {
            if let Some((count, cap_a)) = power::ipc2221_min_via_count(i_a, drill_nm, dt_k) {
                derived_via_count = Some(count);
                pessimistic_capacity_a = Some(cap_a);
            } else {
                conflicts.push(BranchConflict {
                    code: "infeasible_via_count".into(),
                    properties: vec!["min_via_count".into(), "min_via_drill_nm".into()],
                    layer: None,
                    message: format!(
                        "Cannot derive parallel via count for {} A at drill {drill_nm} nm.",
                        current_dec.as_str()
                    ),
                });
            }
        }
        ViaCountDerivation {
            current_a: current_dec.as_str().to_owned(),
            temp_rise_k: temp_rise.as_ref().map(|(d, _)| d.as_str().to_owned()),
            temp_rise_source: temp_rise.as_ref().map(|(_, s)| *s),
            drill_nm: effective_drill_for_count,
            barrel_wall_nm: VIA_PLATING_RANGE_NM.0,
            pessimistic_capacity_a,
            derived_min_via_count: derived_via_count,
            explicit_min_via_count: branch.min_via_count,
            incomplete_intent,
            missing_inputs: missing,
        }
    });

    let explicit_count = branch.min_via_count.map(u32::from).unwrap_or(1);
    let derived_count = derived_via_count.unwrap_or(1);
    let min_via_count = 1u32.max(explicit_count).max(derived_count);
    let min_via_count_provenance = if derived_via_count.is_some_and(|c| c >= explicit_count) {
        DimensionProvenance {
            level: Level::Branch,
            source: "net_branch_ipc2221_via_barrel".into(),
            rule_id: Some(branch.id),
            revision: Some(branch.revision),
            value_nm: i64::from(min_via_count),
        }
    } else if branch.min_via_count.is_some() {
        DimensionProvenance {
            level: Level::Branch,
            source: "net_branch".into(),
            rule_id: Some(branch.id),
            revision: Some(branch.revision),
            value_nm: i64::from(min_via_count),
        }
    } else {
        DimensionProvenance {
            level: Level::Board,
            source: "builtin_default".into(),
            rule_id: None,
            revision: None,
            value_nm: 1,
        }
    };

    let via = ViaResolution {
        min_diameter_nm: min_via_dia.value_nm,
        preferred_diameter_nm: pref_via_dia,
        max_diameter_nm: max_via_dia.value_nm,
        min_drill_nm: min_via_drill.value_nm,
        preferred_drill_nm: pref_via_drill,
        max_drill_nm: max_via_drill.value_nm,
        min_annular_ring_nm: min_annular_ring.value_nm,
        min_via_count,
        min_diameter_provenance: min_via_dia,
        preferred_diameter_provenance: pref_via_dia_prov,
        max_diameter_provenance: max_via_dia,
        min_drill_provenance: min_via_drill,
        preferred_drill_provenance: pref_via_drill_prov,
        max_drill_provenance: max_via_drill,
        min_annular_ring_provenance: min_annular_ring,
        min_via_count_provenance,
        count_derivation,
    };

    let feasible = conflicts.is_empty();
    BranchResolution {
        branch_id: branch.id,
        revision: branch.revision,
        name: branch.name.clone(),
        net: branch.net,
        health,
        review_reasons,
        clearance_nm: clearance_prov.value_nm,
        clearance_level: clearance_prov.level,
        layers,
        via,
        conflicts,
        warnings,
        feasible,
    }
}

/// Recheck net liveness, split watermark and member pads for one branch using targeted
/// footprint lookups rather than scanning the entire board.
fn check_branch_review_reasons(view: BoardView<'_>, branch: &NetBranch) -> Vec<Value> {
    let project = view.project();
    let mut nets = persistent_nets(project, &view.net_counterparts());
    let locals_map = local_ids(project);
    let locals: BTreeSet<Uuid> = locals_map.values().copied().collect();
    nets.extend(locals_map);
    let splits = split_counts(project);
    check_branch_review_reasons_with_maps(view, branch, &nets, &locals, &splits)
}

fn check_branch_review_reasons_with_maps(
    view: BoardView<'_>,
    branch: &NetBranch,
    nets: &BTreeMap<usize, Uuid>,
    locals: &BTreeSet<Uuid>,
    splits: &BTreeMap<Uuid, u32>,
) -> Vec<Value> {
    let project = view.project();
    let mut reasons = Vec::new();
    let net_active = locals.contains(&branch.net)
        || matches!(project.net_registry.canonical_record(branch.net).map(|r| &r.state), Some(State::Active {}));
    if !net_active {
        reasons.push(json!({"kind":"NetInactive"}));
    }
    let current_splits = splits.get(&branch.net).copied().unwrap_or_default();
    if branch.net_splits_seen != current_splits {
        reasons.push(json!({"kind":"NetSplit","net_splits":current_splits}));
    }
    let mut fp_cache: BTreeMap<u64, Option<BTreeMap<String, Option<usize>>>> = BTreeMap::new();
    for &pad in &branch.pads {
        let fp_num = pad.footprint_id();
        let entry = fp_cache.entry(fp_num).or_insert_with(|| {
            let fp_id = format!("footprint-{fp_num}");
            view.footprint(&fp_id).map(|fp| fp.pads.into_iter().map(|p| (p.number, p.net_membership)).collect())
        });
        let pad_str = pad_number_str(pad);
        match entry.as_ref().and_then(|pads| pads.get(&pad_str).copied()) {
            None => reasons.push(json!({"kind":"PadMissing","pad":pad,"actual_net":Value::Null})),
            Some(None) => reasons.push(json!({"kind":"PadUnassigned","pad":pad,"actual_net":Value::Null})),
            Some(Some(membership)) => {
                let actual = nets.get(&membership).copied();
                if actual != Some(branch.net) {
                    reasons.push(json!({"kind":"PadNetChanged","pad":pad,"actual_net":actual}));
                }
            }
        }
    }
    reasons
}

fn pad_number_str(pad: PadRef) -> String {
    let name = pad.geometry_name();
    name.split_once(':').map_or(name.clone(), |(_, num)| num.to_owned())
}

fn validate_layer(view: BoardView<'_>, layer: Option<Uuid>) -> Result<(), CommandError> {
    let Some(layer_id) = layer else {
        return Ok(());
    };
    let is_copper = view
        .layers()
        .into_iter()
        .any(|record| record.purpose == LayerPurpose::Copper && record.id == layer_id);
    if !is_copper {
        return Err(CommandError::InvalidParams("Route rules require a copper layer of the addressed board.".into()));
    }
    Ok(())
}

/// Representative (preferred, min) widths for candidate sorting.
/// Uses the requested layer when present, otherwise the most demanding copper layer.
fn candidate_sort_widths(resolution: &BranchResolution, layer: Option<Uuid>) -> (Option<i64>, i64) {
    if let Some(layer_id) = layer {
        if let Some(row) = resolution.layers.iter().find(|r| r.layer == layer_id) {
            return (row.preferred_width_nm, row.min_width_nm);
        }
    }
    let min_w = resolution.layers.iter().map(|r| r.min_width_nm).max().unwrap_or(track::MIN_WIDTH_NM);
    let pref_w = resolution.layers.iter().filter_map(|r| r.preferred_width_nm).max();
    (pref_w, min_w)
}

/// Shared-pad candidate ordering:
/// descending effective preferred width, descending minimum, ascending name, ascending UUID.
fn compare_candidates(a: &BranchCandidate, b: &BranchCandidate) -> std::cmp::Ordering {
    b.effective_preferred_width_nm
        .cmp(&a.effective_preferred_width_nm)
        .then_with(|| b.effective_min_width_nm.cmp(&a.effective_min_width_nm))
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.branch_id.cmp(&b.branch_id))
}

fn empty_fast_path() -> BranchQueryResult {
    BranchQueryResult {
        net: None,
        selected_source: SelectedSource::NetDefault,
        selected: None,
        candidates: Vec::new(),
        warnings: Vec::new(),
        fast_path: true,
    }
}

/// Look up the persistent net currently assigned to one pad without scanning the full board.
fn pad_persistent_net(view: BoardView<'_>, pad: PadRef) -> Result<Option<Uuid>, CommandError> {
    let fp_id = format!("footprint-{}", pad.footprint_id());
    let fp = view.footprint(&fp_id).ok_or_else(|| CommandError::NotFound(format!("Unknown footprint {fp_id}.")))?;
    let pad_num = pad_number_str(pad);
    let item = fp
        .pads
        .into_iter()
        .find(|p| p.number == pad_num)
        .ok_or_else(|| CommandError::NotFound(format!("Unknown pad {pad_num} on {fp_id}.")))?;
    let Some(membership) = item.net_membership else {
        return Ok(None);
    };
    let project = view.project();
    let mut nets = persistent_nets(project, &view.net_counterparts());
    nets.extend(local_ids(project));
    Ok(nets.get(&membership).copied())
}

/// Resolve active Net Branch candidates containing `pad`, ordered by descending effective
/// preferred width, descending minimum width, ascending name then UUID.
/// Excludes `needs_review` branches from automatic choices with warnings and reasons.
pub fn branches_for_pad(view: BoardView<'_>, pad: PadRef, layer: Option<Uuid>) -> Result<BranchQueryResult, CommandError> {
    validate_layer(view, layer)?;
    let net = pad_persistent_net(view, pad)?;
    if view.project().board.net_branches.is_empty() {
        let mut fast = empty_fast_path();
        fast.net = net;
        return Ok(fast);
    }
    let Some(net_id) = net else {
        return Ok(BranchQueryResult {
            net: None,
            selected_source: SelectedSource::NetDefault,
            selected: None,
            candidates: Vec::new(),
            warnings: Vec::new(),
            fast_path: false,
        });
    };

    let project = view.project();
    let mut nets = persistent_nets(project, &view.net_counterparts());
    let locals_map = local_ids(project);
    let locals: BTreeSet<Uuid> = locals_map.values().copied().collect();
    nets.extend(locals_map);
    let splits = split_counts(project);

    let mut candidates = Vec::new();
    let mut warnings = Vec::new();

    for branch in project.board.net_branches.iter().filter(|b| b.net == net_id && b.pads.binary_search(&pad).is_ok()) {
        let reasons = check_branch_review_reasons_with_maps(view, branch, &nets, &locals, &splits);
        if !reasons.is_empty() {
            warnings.push(BranchWarning {
                code: "needs_review".into(),
                branch_id: Some(branch.id),
                branch_name: Some(branch.name.clone()),
                layer: None,
                message: format!("Excluded net branch '{}' from automatic selection because it needs review.", branch.name),
                reasons,
            });
            continue;
        }
        let resolution = resolve_branch_inner(view, branch, Vec::new(), layer, Mode::Live);
        let (eff_pref, eff_min) = candidate_sort_widths(&resolution, layer);
        candidates.push(BranchCandidate {
            branch_id: branch.id,
            revision: branch.revision,
            name: branch.name.clone(),
            net: branch.net,
            status: CandidateStatus::PadCandidate,
            effective_preferred_width_nm: eff_pref,
            effective_min_width_nm: eff_min,
            resolution,
        });
    }

    candidates.sort_by(compare_candidates);
    let (selected_source, selected) = match candidates.first() {
        Some(top) => (
            SelectedSource::Branch { branch_id: top.branch_id, revision: top.revision, name: top.name.clone() },
            Some(top.resolution.clone()),
        ),
        None => (SelectedSource::NetDefault, None),
    };
    if let Some(sel) = &selected {
        warnings.extend(sel.warnings.iter().cloned());
    }

    Ok(BranchQueryResult { net: Some(net_id), selected_source, selected, candidates, warnings, fast_path: false })
}

/// Resolve active Net Branch candidates containing BOTH `pad_a` and `pad_b` (intersection),
/// ordered by descending effective preferred width, descending minimum, ascending name then UUID.
pub fn branches_for_pad_pair(
    view: BoardView<'_>,
    pad_a: PadRef,
    pad_b: PadRef,
    layer: Option<Uuid>,
) -> Result<BranchQueryResult, CommandError> {
    validate_layer(view, layer)?;
    let net_a = pad_persistent_net(view, pad_a)?;
    let net_b = pad_persistent_net(view, pad_b)?;
    if view.project().board.net_branches.is_empty() {
        let mut fast = empty_fast_path();
        fast.net = if net_a == net_b { net_a } else { None };
        return Ok(fast);
    }
    let (Some(net_id), Some(other_id)) = (net_a, net_b) else {
        return Ok(BranchQueryResult {
            net: None,
            selected_source: SelectedSource::NetDefault,
            selected: None,
            candidates: Vec::new(),
            warnings: Vec::new(),
            fast_path: false,
        });
    };
    if net_id != other_id {
        return Ok(BranchQueryResult {
            net: None,
            selected_source: SelectedSource::NetDefault,
            selected: None,
            candidates: Vec::new(),
            warnings: Vec::new(),
            fast_path: false,
        });
    }

    let project = view.project();
    let mut nets = persistent_nets(project, &view.net_counterparts());
    let locals_map = local_ids(project);
    let locals: BTreeSet<Uuid> = locals_map.values().copied().collect();
    nets.extend(locals_map);
    let splits = split_counts(project);

    let mut candidates = Vec::new();
    let mut warnings = Vec::new();

    for branch in project
        .board
        .net_branches
        .iter()
        .filter(|b| b.net == net_id && b.pads.binary_search(&pad_a).is_ok() && b.pads.binary_search(&pad_b).is_ok())
    {
        let reasons = check_branch_review_reasons_with_maps(view, branch, &nets, &locals, &splits);
        if !reasons.is_empty() {
            warnings.push(BranchWarning {
                code: "needs_review".into(),
                branch_id: Some(branch.id),
                branch_name: Some(branch.name.clone()),
                layer: None,
                message: format!("Excluded net branch '{}' from automatic selection because it needs review.", branch.name),
                reasons,
            });
            continue;
        }
        let resolution = resolve_branch_inner(view, branch, Vec::new(), layer, Mode::Live);
        let (eff_pref, eff_min) = candidate_sort_widths(&resolution, layer);
        candidates.push(BranchCandidate {
            branch_id: branch.id,
            revision: branch.revision,
            name: branch.name.clone(),
            net: branch.net,
            status: CandidateStatus::PadCandidate,
            effective_preferred_width_nm: eff_pref,
            effective_min_width_nm: eff_min,
            resolution,
        });
    }

    candidates.sort_by(compare_candidates);
    let (selected_source, selected) = match candidates.first() {
        Some(top) => (
            SelectedSource::Branch { branch_id: top.branch_id, revision: top.revision, name: top.name.clone() },
            Some(top.resolution.clone()),
        ),
        None => (SelectedSource::NetDefault, None),
    };
    if let Some(sel) = &selected {
        warnings.extend(sel.warnings.iter().cloned());
    }

    Ok(BranchQueryResult { net: Some(net_id), selected_source, selected, candidates, warnings, fast_path: false })
}

/// Seed copper identity for `branches_for_copper`.
enum CopperSeed {
    Track { index: usize, layer: Uuid, width_nm: i64 },
    Arc { index: usize, layer: Uuid, width_nm: i64 },
    Via { index: usize },
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BfsNode {
    Track(usize),
    Arc(usize),
    Via(usize),
    Pad(PadRef),
    ZoneIsland(usize, usize),
}

struct CopperItem {
    layers: Vec<Uuid>,
    contour: Contour,
    bounds: [f64; 4],
    via_net: Option<Uuid>,
}

fn shares_layer(a: &[Uuid], b: &[Uuid]) -> bool {
    a.iter().any(|l| b.contains(l))
}

fn find_copper_seed(view: BoardView<'_>, copper_id: Uuid, layer: Option<Uuid>) -> Result<CopperSeed, CommandError> {
    if let Ok(index) = view.tracks().binary_search_by_key(&copper_id, |t| t.id) {
        let t = &view.tracks()[index];
        if let Some(req) = layer {
            if req != t.layer {
                return Err(CommandError::InvalidParams("Requested layer does not match the addressed track.".into()));
            }
        }
        return Ok(CopperSeed::Track { index, layer: t.layer, width_nm: t.width_nm });
    }
    if let Ok(index) = view.arc_tracks().binary_search_by_key(&copper_id, |a| a.id) {
        let a = &view.arc_tracks()[index];
        if let Some(req) = layer {
            if req != a.layer {
                return Err(CommandError::InvalidParams("Requested layer does not match the addressed arc track.".into()));
            }
        }
        return Ok(CopperSeed::Arc { index, layer: a.layer, width_nm: a.width_nm });
    }
    if let Ok(index) = view.vias().binary_search_by_key(&copper_id, |v| v.id) {
        let v = &view.vias()[index];
        if let Some(req) = layer {
            if let Some(span) = &v.span {
                if !span.layers().contains(&req) {
                    return Err(CommandError::InvalidParams("Requested layer is outside the addressed via span.".into()));
                }
            }
        }
        return Ok(CopperSeed::Via { index });
    }
    Err(CommandError::NotFound("Unknown copper object.".into()))
}

/// Bounded local BFS starting from `copper_id`, touching only copper spatially overlapping
/// the expanding connected component. Returns all pads and persistent nets in that component.
fn collect_connected_component(
    view: BoardView<'_>,
    seed: &CopperSeed,
    nets: &BTreeMap<usize, Uuid>,
) -> Result<(BTreeSet<PadRef>, BTreeSet<Uuid>), CommandError> {
    let project = view.project();
    let all_copper_layers: Vec<Uuid> = view
        .layers()
        .into_iter()
        .filter(|record| record.purpose == LayerPurpose::Copper)
        .map(|record| record.id)
        .collect();

    let tracks = view.tracks();
    let arcs = view.arc_tracks();
    let vias = view.vias();

    // Build bounding boxes only for spatial indexing (lazy contour creation for visited nodes).
    let mut track_bounds = Vec::with_capacity(tracks.len());
    for t in tracks {
        let half = t.width_nm as f64 / 2.0;
        let min_x = t.start.x_nm.min(t.end.x_nm) as f64 - half;
        let min_y = t.start.y_nm.min(t.end.y_nm) as f64 - half;
        let max_x = t.start.x_nm.max(t.end.x_nm) as f64 + half;
        let max_y = t.start.y_nm.max(t.end.y_nm) as f64 + half;
        track_bounds.push([min_x, min_y, max_x, max_y]);
    }
    let mut arc_geoms: Vec<Option<ArcGeometry>> = Vec::with_capacity(arcs.len());
    let mut arc_bounds = Vec::with_capacity(arcs.len());
    for a in arcs {
        let geom = ArcGeometry::from_track(a).map_err(CommandError::Unavailable)?;
        arc_bounds.push(geom.bounds());
        arc_geoms.push(Some(geom));
    }
    let mut via_bounds = Vec::with_capacity(vias.len());
    for v in vias {
        let half = v.diameter_nm as f64 / 2.0;
        via_bounds.push([v.at.x_nm as f64 - half, v.at.y_nm as f64 - half, v.at.x_nm as f64 + half, v.at.y_nm as f64 + half]);
    }

    let track_index = BoundsIndex::new(track_bounds.clone());
    let arc_index = BoundsIndex::new(arc_bounds.clone());
    let via_index = BoundsIndex::new(via_bounds.clone());

    let ready_fill = if view.zones().is_empty() {
        None
    } else {
        match view.observe_zone_fill().1 {
            FillObservation::Ready { fill, .. } => Some(fill),
            _ => None,
        }
    };

    let build_track = |i: usize| -> CopperItem {
        let t = &tracks[i];
        let contour = Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.0);
        CopperItem { layers: vec![t.layer], contour, bounds: track_bounds[i], via_net: None }
    };
    let build_arc = |i: usize| -> CopperItem {
        let a = &arcs[i];
        let contour = Contour::arc(arc_geoms[i].as_ref().expect("arc geometry built").clone());
        CopperItem { layers: vec![a.layer], contour, bounds: arc_bounds[i], via_net: None }
    };
    let build_via = |i: usize| -> CopperItem {
        let v = &vias[i];
        let layers = v.span.as_ref().map_or_else(|| all_copper_layers.clone(), |s| s.layers());
        let contour = Contour::capsule(v.at, v.at, v.diameter_nm as f64 / 2.0);
        let via_net = v
            .net_assignment
            .filter(|a| a.project == project.id && a.scope == project.net_scope())
            .map(|a| a.net);
        CopperItem { layers, contour, bounds: via_bounds[i], via_net }
    };

    // Cached pad copper per encountered PadRef: (layers+contours, persistent net).
    let mut pad_cache: BTreeMap<PadRef, (Vec<(Uuid, Contour, [f64; 4])>, Option<Uuid>)> = BTreeMap::new();
    let mut visited_fps: BTreeSet<String> = BTreeSet::new();

    let mut visited: BTreeSet<BfsNode> = BTreeSet::new();
    let mut queue: VecDeque<BfsNode> = VecDeque::new();
    let mut component_pads: BTreeSet<PadRef> = BTreeSet::new();
    let mut component_nets: BTreeSet<Uuid> = BTreeSet::new();

    let start_node = match *seed {
        CopperSeed::Track { index, .. } => BfsNode::Track(index),
        CopperSeed::Arc { index, .. } => BfsNode::Arc(index),
        CopperSeed::Via { index } => BfsNode::Via(index),
    };
    visited.insert(start_node);
    queue.push_back(start_node);

    while let Some(node) = queue.pop_front() {
        let shapes: Vec<(Vec<Uuid>, Contour, [f64; 4])> = match node {
            BfsNode::Track(i) => {
                let item = build_track(i);
                vec![(item.layers, item.contour, item.bounds)]
            }
            BfsNode::Arc(i) => {
                let item = build_arc(i);
                vec![(item.layers, item.contour, item.bounds)]
            }
            BfsNode::Via(i) => {
                let item = build_via(i);
                if let Some(net) = item.via_net {
                    component_nets.insert(net);
                }
                vec![(item.layers, item.contour, item.bounds)]
            }
            BfsNode::Pad(pad_ref) => {
                component_pads.insert(pad_ref);
                if let Some((lands, net)) = pad_cache.get(&pad_ref) {
                    if let Some(net) = net {
                        component_nets.insert(*net);
                    }
                    lands.iter().map(|(l, c, b)| (vec![*l], c.clone(), *b)).collect()
                } else {
                    Vec::new()
                }
            }
            BfsNode::ZoneIsland(z_idx, i_idx) => {
                if let Some(fill) = &ready_fill {
                    let zone = &fill.zones[z_idx];
                    component_nets.insert(zone.net);
                    let island = &zone.islands[i_idx];
                    if let Some(bounds) = island.region.bounds_nm() {
                        let anchor = crate::schematic::Point {
                            x_nm: bounds[0].round() as i64,
                            y_nm: bounds[1].round() as i64,
                        };
                        let contour = Contour::from_regions(std::sync::Arc::new(island.region.clone()), anchor);
                        vec![(vec![zone.layer], contour, bounds)]
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            }
        };

        for (layers, contour, bounds) in shapes {
            // 1. Touching tracks
            for ti in track_index.candidates(bounds, 0.0) {
                if visited.contains(&BfsNode::Track(ti)) || !layers.contains(&tracks[ti].layer) {
                    continue;
                }
                let cand = build_track(ti);
                if contour.touches(&cand.contour) {
                    visited.insert(BfsNode::Track(ti));
                    queue.push_back(BfsNode::Track(ti));
                }
            }
            // 2. Touching arc tracks
            for ai in arc_index.candidates(bounds, 0.0) {
                if visited.contains(&BfsNode::Arc(ai)) || !layers.contains(&arcs[ai].layer) {
                    continue;
                }
                let cand = build_arc(ai);
                if contour.touches(&cand.contour) {
                    visited.insert(BfsNode::Arc(ai));
                    queue.push_back(BfsNode::Arc(ai));
                }
            }
            // 3. Touching vias
            for vi in via_index.candidates(bounds, 0.0) {
                if visited.contains(&BfsNode::Via(vi)) {
                    continue;
                }
                let cand = build_via(vi);
                if shares_layer(&layers, &cand.layers) && contour.touches(&cand.contour) {
                    visited.insert(BfsNode::Via(vi));
                    queue.push_back(BfsNode::Via(vi));
                }
            }
            // 4. Touching pads via spatially bounded footprint query
            for fp in view.footprints_meeting(bounds) {
                if visited_fps.insert(fp.id.clone()) {
                    for p in fp.pads {
                        let Some(pad) = Pad::parse(&fp.id, &p.number) else { continue };
                        let pad_ref: PadRef = pad.into();
                        let net = p.net_membership.and_then(|idx| nets.get(&idx).copied());
                        let mut lands = Vec::new();
                        for &l in &all_copper_layers {
                            if let Some(land) = p.copper_land_on(l) {
                                let c = land.contour();
                                let b = c.bounds();
                                lands.push((l, c, b));
                            }
                        }
                        pad_cache.insert(pad_ref, (lands, net));
                    }
                }
            }
            for (&pad_ref, (lands, _)) in &pad_cache {
                if visited.contains(&BfsNode::Pad(pad_ref)) {
                    continue;
                }
                let touches_pad = lands.iter().any(|(l, c, b)| {
                    layers.contains(l)
                        && !(b[2] < bounds[0] || b[0] > bounds[2] || b[3] < bounds[1] || b[1] > bounds[3])
                        && contour.touches(c)
                });
                if touches_pad {
                    visited.insert(BfsNode::Pad(pad_ref));
                    queue.push_back(BfsNode::Pad(pad_ref));
                }
            }
            // 5. Touching ready zone fill islands (only when zones exist and fill is Ready)
            if let Some(fill) = &ready_fill {
                for (z_idx, zone) in fill.zones.iter().enumerate() {
                    if !layers.contains(&zone.layer) {
                        continue;
                    }
                    for (i_idx, island) in zone.islands.iter().enumerate() {
                        if visited.contains(&BfsNode::ZoneIsland(z_idx, i_idx)) {
                            continue;
                        }
                        let Some(ib) = island.region.bounds_nm() else { continue };
                        if ib[2] < bounds[0] || ib[0] > bounds[2] || ib[3] < bounds[1] || ib[1] > bounds[3] {
                            continue;
                        }
                        let anchor = crate::schematic::Point {
                            x_nm: ib[0].round() as i64,
                            y_nm: ib[1].round() as i64,
                        };
                        let ic = Contour::from_regions(std::sync::Arc::new(island.region.clone()), anchor);
                        if contour.touches(&ic) {
                            visited.insert(BfsNode::ZoneIsland(z_idx, i_idx));
                            queue.push_back(BfsNode::ZoneIsland(z_idx, i_idx));
                        }
                    }
                }
            }
        }
    }

    Ok((component_pads, component_nets))
}

/// Contact-aware branch query for a routed track, arc track, or via UUID.
///
/// Work is bounded to the contacted net and connected copper component. Offers active
/// branches on that net with at least one member pad in the component:
/// 1. Widest unfinished branch (members both on and off the component) with a track
///    at least its minimum width on that layer, or a via.
/// 2. Widest completed branch (all members on the component) compatible with the contact.
/// 3. Tracks below every candidate's minimum stay at Net Default while keeping offered
///    candidates in `candidates` for deliberate promotion.
pub fn branches_for_copper(
    view: BoardView<'_>,
    copper_id: Uuid,
    layer: Option<Uuid>,
) -> Result<BranchQueryResult, CommandError> {
    validate_layer(view, layer)?;
    let seed = find_copper_seed(view, copper_id, layer)?;
    if view.project().board.net_branches.is_empty() {
        return Ok(empty_fast_path());
    }

    let project = view.project();
    let mut nets = persistent_nets(project, &view.net_counterparts());
    let locals_map = local_ids(project);
    let locals: BTreeSet<Uuid> = locals_map.values().copied().collect();
    nets.extend(locals_map);

    let (component_pads, component_nets) = collect_connected_component(view, &seed, &nets)?;

    if component_nets.is_empty() {
        return Ok(BranchQueryResult {
            net: None,
            selected_source: SelectedSource::NetDefault,
            selected: None,
            candidates: Vec::new(),
            warnings: Vec::new(),
            fast_path: false,
        });
    }
    if component_nets.len() > 1 {
        return Ok(BranchQueryResult {
            net: None,
            selected_source: SelectedSource::NetDefault,
            selected: None,
            candidates: Vec::new(),
            warnings: vec![BranchWarning {
                code: "conflicting_nets".into(),
                branch_id: None,
                branch_name: None,
                layer,
                message: "Connected copper joins multiple distinct persistent nets; staying at Net Default.".into(),
                reasons: component_nets.iter().map(|n| json!({"net": n})).collect(),
            }],
            fast_path: false,
        });
    }

    let net_id = *component_nets.iter().next().unwrap();
    let splits = split_counts(project);

    let (contact_layer, contact_width_nm, is_via) = match seed {
        CopperSeed::Track { layer: l, width_nm, .. } | CopperSeed::Arc { layer: l, width_nm, .. } => {
            (Some(l), Some(width_nm), false)
        }
        CopperSeed::Via { .. } => (layer, None, true),
    };

    let mut unfinished_compat = Vec::new();
    let mut completed_compat = Vec::new();
    let mut below_min = Vec::new();
    let mut warnings = Vec::new();

    for branch in project.board.net_branches.iter().filter(|b| b.net == net_id) {
        let has_on = branch.pads.iter().any(|p| component_pads.contains(p));
        if !has_on {
            continue;
        }
        let reasons = check_branch_review_reasons_with_maps(view, branch, &nets, &locals, &splits);
        if !reasons.is_empty() {
            warnings.push(BranchWarning {
                code: "needs_review".into(),
                branch_id: Some(branch.id),
                branch_name: Some(branch.name.clone()),
                layer: None,
                message: format!("Excluded net branch '{}' from automatic selection because it needs review.", branch.name),
                reasons,
            });
            continue;
        }

        let resolution = resolve_branch_inner(view, branch, Vec::new(), contact_layer, Mode::Live);
        let (eff_pref, eff_min) = candidate_sort_widths(&resolution, contact_layer);
        let has_off = branch.pads.iter().any(|p| !component_pads.contains(p));
        let compatible = if is_via {
            true
        } else {
            let width_nm = contact_width_nm.unwrap_or(0);
            let layer_min = contact_layer
                .and_then(|l| resolution.layers.iter().find(|r| r.layer == l).map(|r| r.min_width_nm))
                .unwrap_or(eff_min);
            width_nm >= layer_min
        };

        let status = if !compatible {
            CandidateStatus::BelowMinimum
        } else if has_off {
            CandidateStatus::UnfinishedCompatible
        } else {
            CandidateStatus::CompletedCompatible
        };

        let cand = BranchCandidate {
            branch_id: branch.id,
            revision: branch.revision,
            name: branch.name.clone(),
            net: branch.net,
            status,
            effective_preferred_width_nm: eff_pref,
            effective_min_width_nm: eff_min,
            resolution,
        };

        match status {
            CandidateStatus::UnfinishedCompatible => unfinished_compat.push(cand),
            CandidateStatus::CompletedCompatible => completed_compat.push(cand),
            CandidateStatus::BelowMinimum => below_min.push(cand),
            CandidateStatus::PadCandidate => {}
        }
    }

    unfinished_compat.sort_by(compare_candidates);
    completed_compat.sort_by(compare_candidates);
    below_min.sort_by(compare_candidates);

    let (selected_source, selected) = if let Some(top) = unfinished_compat.first() {
        (
            SelectedSource::Branch { branch_id: top.branch_id, revision: top.revision, name: top.name.clone() },
            Some(top.resolution.clone()),
        )
    } else if let Some(top) = completed_compat.first() {
        (
            SelectedSource::Branch { branch_id: top.branch_id, revision: top.revision, name: top.name.clone() },
            Some(top.resolution.clone()),
        )
    } else {
        (SelectedSource::NetDefault, None)
    };

    if let Some(sel) = &selected {
        warnings.extend(sel.warnings.iter().cloned());
    }

    let mut candidates = unfinished_compat;
    candidates.extend(completed_compat);
    candidates.extend(below_min);

    Ok(BranchQueryResult { net: Some(net_id), selected_source, selected, candidates, warnings, fast_path: false })
}

/// Contact-aware branch query at a point `at` (for `pcb.route_rules` `at` queries when the board
/// has branches). Inspects the copper directly touching `at` on `layer` (or any copper layer if
/// `layer` is omitted) and delegates to `branches_for_pad` or `branches_for_copper`.
pub(crate) fn branches_for_point(
    view: BoardView<'_>,
    at: crate::schematic::Point,
    layer: Option<Uuid>,
) -> Result<BranchQueryResult, CommandError> {
    if view.project().board.net_branches.is_empty() {
        return Ok(empty_fast_path());
    }
    let contact = Contour::capsule(at, at, 0.0);
    let bounds = contact.bounds();
    // 1. Check placed pads touching `at` first (pad contact at exact pad).
    for fp in view.footprints_meeting(bounds) {
        for p in fp.pads {
            let Some(pad) = Pad::parse(&fp.id, &p.number) else { continue };
            let hits = match layer {
                Some(l) => p.copper_land_on(l).is_some_and(|land| land.contour().touches(&contact)),
                None => p.copper_lands().any(|land| land.contour().touches(&contact)),
            };
            if hits {
                return branches_for_pad(view, pad.into(), layer);
            }
        }
    }
    // 2. Check tracks touching `at`.
    for t in view.tracks() {
        if layer.is_some_and(|l| l != t.layer) {
            continue;
        }
        if Contour::capsule(t.start, t.end, t.width_nm as f64 / 2.0).touches(&contact) {
            return branches_for_copper(view, t.id, Some(t.layer));
        }
    }
    // 3. Check arc tracks touching `at`.
    for a in view.arc_tracks() {
        if layer.is_some_and(|l| l != a.layer) {
            continue;
        }
        if let Ok(geom) = ArcGeometry::from_track(a) {
            if Contour::arc(geom).touches(&contact) {
                return branches_for_copper(view, a.id, Some(a.layer));
            }
        }
    }
    // 4. Check vias touching `at`.
    for v in view.vias() {
        if let Some(l) = layer {
            if let Some(span) = &v.span {
                if !span.layers().contains(&l) {
                    continue;
                }
            }
        }
        if Contour::capsule(v.at, v.at, v.diameter_nm as f64 / 2.0).touches(&contact) {
            return branches_for_copper(view, v.id, layer);
        }
    }
    Ok(BranchQueryResult {
        net: None,
        selected_source: SelectedSource::NetDefault,
        selected: None,
        candidates: Vec::new(),
        warnings: Vec::new(),
        fast_path: false,
    })
}

/// Resolve a `BranchQueryResult` for an explicit `branch_id` query (e.g. `pcb.route_rules` with `branch`).
pub(crate) fn query_for_branch(
    view: BoardView<'_>,
    branch_id: Uuid,
    layer: Option<Uuid>,
) -> Result<BranchQueryResult, CommandError> {
    let resolution = resolve_branch(view, branch_id, layer)?;
    let warnings = resolution.warnings.clone();
    if resolution.health == BranchHealth::NeedsReview {
        return Ok(BranchQueryResult {
            net: Some(resolution.net),
            selected_source: SelectedSource::NetDefault,
            selected: Some(resolution),
            candidates: Vec::new(),
            warnings,
            fast_path: false,
        });
    }
    let (eff_pref, eff_min) = candidate_sort_widths(&resolution, layer);
    let candidate = BranchCandidate {
        branch_id: resolution.branch_id,
        revision: resolution.revision,
        name: resolution.name.clone(),
        net: resolution.net,
        status: CandidateStatus::PadCandidate,
        effective_preferred_width_nm: eff_pref,
        effective_min_width_nm: eff_min,
        resolution: resolution.clone(),
    };
    Ok(BranchQueryResult {
        net: Some(resolution.net),
        selected_source: SelectedSource::Branch {
            branch_id: resolution.branch_id,
            revision: resolution.revision,
            name: resolution.name.clone(),
        },
        selected: Some(resolution),
        candidates: vec![candidate],
        warnings,
        fast_path: false,
    })
}

/// Unused helper guard so `Membership` import stays clean if refactored.
#[allow(dead_code)]
fn _membership_marker(_: &Membership) {}
