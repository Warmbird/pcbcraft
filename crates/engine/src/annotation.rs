//! Reference designator proposals for existing schematic part instances.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    CommandError, MAX_REFERENCE_NUMBER, PartInstance, Point, Project, Session, SheetTarget,
    schematic::{SymbolPlacement, check_reference},
};

/// Preview schematic reference designators without publishing any edit.
pub const PREVIEW: &str = "annotate.preview";

mod apply;
pub use apply::APPLY;
pub(crate) use apply::ReviewedPreview;
pub(crate) mod options;
pub mod ranges;
use options::Options;

#[cfg(test)]
mod duplicates_tests;
#[cfg(test)]
mod order_tests;
#[cfg(test)]
mod range_tests;
#[cfg(test)]
pub(crate) mod tests;

/// The parts a preview may rename. Every other part keeps and reserves its displayed reference.
#[derive(Debug)]
pub(crate) enum Scope {
    /// Every part in the project.
    Project,
    /// Parts with a unit on this sheet.
    Sheet(SheetTarget),
    /// These part instances, wherever their units are placed.
    Parts(BTreeSet<u64>),
}

impl Scope {
    /// The one sheet a sheet scope covers; the other scopes walk every page.
    fn sheet(&self) -> Option<SheetTarget> {
        match self {
            Self::Sheet(sheet) => Some(*sheet),
            Self::Project | Self::Parts(_) => None,
        }
    }

    /// Whether `part` may be renamed: a part scope admits only its listed parts.
    fn includes(&self, part: u64) -> bool {
        match self {
            Self::Parts(parts) => parts.contains(&part),
            Self::Project | Self::Sheet(_) => true,
        }
    }
}

/// Resolve a validated part-instance list. A part that is not in the project is refused, not
/// ignored, so a stale selection cannot silently shrink the scope.
fn part_scope(project: &Project, value: &Value) -> Result<Scope, CommandError> {
    let ids = crate::board::assignment::component_ids(value).ok_or_else(|| CommandError::InvalidParams("invalid part instance IDs".into()))?;
    match ids.iter().find(|id| !project.components.contains_key(id)) {
        Some(id) => Err(CommandError::NotFound(format!("unknown part instance component-{id}"))),
        None => Ok(Scope::Parts(ids.into_iter().collect())),
    }
}

/// One representative unit for the shared designator of a part instance.
struct Target<'a> {
    part: &'a PartInstance,
    unit: &'a SymbolPlacement,
    page: usize,
    at: Point,
    sheet: Uuid,
    /// Every sheet holding a unit of the part, in project order; its shared designator changes on all.
    sheets: Vec<Uuid>,
    occurrence: Uuid,
}

#[derive(Serialize)]
struct Row<'a> {
    #[serde(skip)]
    ordinal: u64,
    part_instance: String,
    symbol: String,
    sheet: Uuid,
    sheets: Vec<Uuid>,
    occurrence: Uuid,
    at: Point,
    locked: bool,
    current: &'a str,
    proposed: String,
}

/// A displayed reference shared by more than one physical part instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DuplicateReference {
    pub reference: String,
    pub part_instances: Vec<String>,
}

#[derive(Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
enum Finding<'a> {
    DuplicateReference { reference: &'a str, part_instances: Vec<String> },
    RangedSlotCollision { prefix: &'a str, number: usize },
    DuplicateLockedReference { reference: &'a str, part_instances: Vec<String> },
    NoAvailableReference { part_instance: String },
    StartCollision { part_instance: String, reference: String, sheet: Uuid },
    RangeOverlap { sheets: [Uuid; 2], prefixes: [Option<String>; 2], bounds: [[usize; 2]; 2], relation: &'static str },
    RangePolicyConflict { part_instance: String, sheets: [Uuid; 2] },
    MoreRangeOverlaps,
    OutsideRange { part_instance: String, reference: &'a str, sheet: Uuid, start: usize, end: usize },
    RangeFull { part_instance: String, sheet: Uuid, start: usize, end: usize },
    RangedSuffixStartsWithDigit { sheet: Uuid },
    StartOutsideRange { sheet: Uuid, start: usize, minimum: usize, maximum: usize },
}

#[derive(Serialize)]
struct Preview<'a> {
    rows: Vec<Row<'a>>,
    errors: Vec<Finding<'a>>,
}

/// List, in project order, every sheet holding a unit of `part`, including sheets outside a
/// narrower scope: Apply renames the shared designator of all its units. The part/unit index and
/// each sheet's sorted placements make this a binary search per placed unit and sheet.
fn part_sheets(project: &Project, part: u64) -> Vec<Uuid> {
    let symbols: Vec<u64> =
        project.units.range((part, String::new())..).take_while(|((owner, _), _)| *owner == part).map(|(_, symbol)| *symbol).collect();
    project
        .sheets
        .iter()
        .filter(|sheet| symbols.iter().any(|symbol| sheet.symbols.binary_search_by_key(symbol, |unit| unit.ordinal).is_ok()))
        .map(|sheet| sheet.sheet_id)
        .collect()
}

/// Choose the lowest-ID in-scope unit, then sort by Browser page, spatial key and stable part ID.
/// A part scope keeps every unit of a listed part, so its units stay together.
fn targets<'a>(project: &'a Project, scope: &Scope, options: &Options) -> Vec<Target<'a>> {
    let occurrences: BTreeMap<_, _> =
        project.occurrence_instances().sheet_occurrences.into_iter().map(|occurrence| (occurrence.definition, occurrence.id)).collect();
    #[cfg(test)]
    tests::count_work(|work| work.occurrences += occurrences.len());
    let sheets: BTreeMap<_, _> = project.sheets.iter().map(|sheet| (sheet.sheet_id, sheet)).collect();
    let mut representatives: BTreeMap<u64, Target<'_>> = BTreeMap::new();
    for (page, address) in project.page_order().into_iter().enumerate().filter(|(_, address)| scope.sheet().is_none_or(|scope| scope == *address)) {
        let (Some(sheet), Some(&occurrence)) = (sheets.get(&address.sheet), occurrences.get(&address.sheet)) else { continue };
        for unit in sheet.symbols.iter() {
            #[cfg(test)]
            tests::count_work(|work| work.units += 1);
            if scope.includes(unit.component)
                && representatives
                    .get(&unit.component)
                    .is_none_or(|target| (unit.unit_id(), unit.ordinal) < (target.unit.unit_id(), target.unit.ordinal))
                && let Some(part) = project.components.get(&unit.component)
            {
                representatives
                    .insert(unit.component, Target { part, unit, page, at: unit.position, sheet: sheet.sheet_id, sheets: Vec::new(), occurrence });
            }
        }
    }
    if project.sheets.len() <= 1 {
        for target in representatives.values_mut() {
            target.sheets.push(target.sheet);
        }
    } else if representatives.len() <= project.sheets.len() {
        for (&component, target) in &mut representatives {
            target.sheets = part_sheets(project, component);
        }
    } else {
        for sheet in project.sheets.iter() {
            for unit in sheet.symbols.iter() {
                if let Some(target) = representatives.get_mut(&unit.component)
                    && target.sheets.last() != Some(&sheet.sheet_id)
                {
                    target.sheets.push(sheet.sheet_id);
                }
            }
        }
    }
    let mut targets: Vec<_> = representatives.into_values().collect();
    for target in &mut targets {
        target.at = options.point(target.unit);
    }
    targets.sort_unstable_by_key(|target| {
        #[cfg(test)]
        tests::count_work(|work| work.sort_keys += 1);
        (target.page, options.key(target.at), target.part.ordinal)
    });
    targets
}

/// Reserve all visible names that won't be edited. With `reset_duplicates`, each duplicate group
/// treats locked claimants and out-of-scope claimants as fixed, even when the whole group is
/// outside the scope (Apply checks the entire project). Groups with
/// two or more locked claimants report `duplicate_locked_reference` and stay unchanged; groups
/// with two or more fixed claimants (for example one locked plus one out-of-scope, or two
/// out-of-scope claimants) report `duplicate_reference` and stay unchanged; when exactly one
/// claimant is fixed (locked or out-of-scope), that claimant keeps the reference rather than the
/// first claimant in annotation order; otherwise the first claimant in annotation order keeps it,
/// and only the remaining claimants in the group are renamed. Without `reset_duplicates`,
/// duplicates stay unchanged. Report any that involve the scope, plus all others if a proposed
/// rename would trigger Apply's project-wide uniqueness check. Proposals only change display names.
fn plan<'a>(project: &Project, targets: &[Target<'a>], parts: impl Iterator<Item = &'a PartInstance>, options: &Options) -> Preview<'a> {
    let mut occupied: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for part in parts {
        #[cfg(test)]
        tests::count_work(|work| work.references += 1);
        occupied.entry(part.reference()).or_default().push(part);
    }
    let target_rank: BTreeMap<_, _> = targets.iter().enumerate().map(|(rank, target)| (target.part.ordinal, rank)).collect();
    let mut errors = Vec::new();
    let mut to_rename = BTreeSet::new();
    if options.reset_duplicates {
        for (&reference, parts) in &occupied {
            if parts.len() <= 1 {
                continue;
            }
            let locked_count = parts.iter().filter(|part| !part.can_annotate_designator()).count();
            let fixed_count = parts.iter().filter(|part| !part.can_annotate_designator() || !target_rank.contains_key(&part.ordinal)).count();
            if locked_count >= 2 {
                errors.push(Finding::DuplicateLockedReference { reference, part_instances: parts.iter().map(|part| part.id()).collect() });
            } else if fixed_count >= 2 {
                errors.push(Finding::DuplicateReference { reference, part_instances: parts.iter().map(|part| part.id()).collect() });
            } else {
                let keeper = parts
                    .iter()
                    .find(|part| !part.can_annotate_designator() || !target_rank.contains_key(&part.ordinal))
                    .or_else(|| parts.iter().min_by_key(|part| target_rank.get(&part.ordinal).copied().unwrap_or(usize::MAX)))
                    .map(|part| part.ordinal);
                for part in parts {
                    if Some(part.ordinal) != keeper {
                        to_rename.insert(part.ordinal);
                    }
                }
            }
        }
    }
    let is_placeholder = |part: &PartInstance| part.reference().strip_prefix(part.definition.reference_prefix()) == Some("?");
    let eligible = |part: &PartInstance| {
        if options.reset_duplicates {
            to_rename.contains(&part.ordinal)
        } else {
            part.can_annotate_designator()
                && occupied.get(part.reference()).is_some_and(|parts| parts.len() == 1)
                && (options.renumber_unlocked || is_placeholder(part))
        }
    };
    let mut reserved: BTreeSet<_> = if options.reset_duplicates {
        occupied.keys().map(|&reference| reference.to_owned()).collect()
    } else {
        occupied
            .iter()
            .filter(|(_, parts)| !matches!(parts.as_slice(), [only] if target_rank.contains_key(&only.ordinal) && eligible(only)))
            .map(|(&reference, _)| reference.to_owned())
            .collect()
    };
    let has_ranges = ranges::has_ranges(project);
    let range_index = has_ranges.then(|| ranges::RangeIndex::new(project));
    if let Some(index) = &range_index {
        errors.extend(ranges::conflicts(project, index));
    }
    // Kept parts outside the scope can already own a ranged slot. Resolve their pools as
    // well as the pools of proposed edits, but only report policy conflicts in the scope.
    let policies = ranges::part_ranges(
        project,
        project.sheets.iter().flat_map(|sheet| sheet.symbols.iter().map(|unit| (sheet.sheet_id, unit.component))),
        &project.components,
    );
    let mut numeric = ranges::SlotClaims::default();
    if has_ranges {
        let mut kept = BTreeMap::new();
        for (&reference, owners) in &occupied {
            if !reserved.contains(reference) {
                continue;
            }
            let Some((prefix, number)) = ranges::displayed_slot(reference) else { continue };
            // Duplicate repair reserves the literal, but only its remaining owners claim the slot.
            let mut retained = owners.iter().filter(|part| !to_rename.contains(&part.ordinal));
            let ranged = retained.clone().any(|part| ranges::claims_range(part, prefix, policies.get(&part.ordinal).copied()));
            let (collision, in_scope) = kept.entry((prefix, number)).or_insert((false, false));
            *collision |= !numeric.allows(prefix, number, ranged);
            *in_scope |= retained.any(|part| target_rank.contains_key(&part.ordinal));
            numeric.record(prefix, number, ranged);
        }
        errors.extend(kept.into_iter().filter_map(|((prefix, number), (collision, in_scope))| {
            (collision && in_scope).then_some(Finding::RangedSlotCollision { prefix, number })
        }));
    }
    let mut invalid_suffixes = BTreeSet::new();
    let mut invalid_starts = BTreeSet::new();
    let mut cursors = BTreeMap::new();
    let mut resolved_rules = BTreeMap::new();
    for target in targets {
        if let Some(ranges::PartRange::Owned { owner, .. }) = policies.get(&target.part.ordinal) {
            let prefix = target.part.definition.reference_prefix();
            resolved_rules.entry((owner.sheet, prefix)).or_insert_with(|| range_index.as_ref().and_then(|index| index.pool(*owner, prefix)));
        }
    }
    let policy = |ordinal, prefix| {
        let Some(ranges::PartRange::Owned { owner, .. }) = policies.get(&ordinal) else { return (None, &[][..]) };
        resolved_rules
            .get(&(owner.sheet, prefix))
            .and_then(Option::as_ref)
            .map_or((None, &[][..]), |(range, children)| (Some((*owner, *range)), children.as_slice()))
    };
    let mut explicit = BTreeMap::new();
    // Claim each valid explicit first reference before automatic allocation, including when
    // the start belongs to an inherited pool shared with an earlier automatic sheet.
    if !options.sheets.is_empty() {
        for target in targets {
            let part = target.part;
            if !eligible(part) || matches!(policies.get(&part.ordinal), Some(ranges::PartRange::Conflict(_))) {
                continue;
            }
            let Some(settings) = options.sheets.get(&target.sheet) else { continue };
            let Some(start) = settings.start else { continue };
            let prefix = part.definition.reference_prefix();
            let (rule, children) = policy(part.ordinal, prefix);
            if rule.is_some() && settings.suffix.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                continue;
            }
            let (min, max) = rule.map_or((1, MAX_REFERENCE_NUMBER), |(_, range)| (range.start, range.end));
            let key = (rule.map(|(owner, _)| owner.sheet), Some(target.sheet), prefix);
            if let std::collections::btree_map::Entry::Vacant(entry) = cursors.entry(key) {
                if !(min..=max).contains(&start) || ranges::skip_children(start, children) != start {
                    errors.push(Finding::StartOutsideRange { sheet: target.sheet, start, minimum: min, maximum: max });
                    entry.insert(max + 1);
                    invalid_starts.insert(key);
                } else {
                    let slots = has_ranges.then_some((&mut numeric, rule.is_some()));
                    let result =
                        reserve_reference(prefix, &settings.suffix, entry.insert(start), true, Pool { limit: max, children, slots }, &mut reserved);
                    explicit.insert(part.ordinal, result);
                }
            }
        }
    }
    let mut rows = Vec::with_capacity(targets.len());
    let mut numbering_errors = Vec::new();
    for target in targets {
        #[cfg(test)]
        tests::count_work(|work| work.rows += 1);
        let part = target.part;
        let mut proposed = part.reference().to_owned();
        let prefix = part.definition.reference_prefix();
        let (rule, children) = policy(part.ordinal, prefix);
        if let Some(ranges::PartRange::Conflict(sheets)) = policies.get(&part.ordinal) {
            errors.push(Finding::RangePolicyConflict { part_instance: part.id(), sheets: *sheets });
        } else if eligible(part) {
            let settings = options.sheets.get(&target.sheet);
            let suffix = settings.map_or("", |settings| settings.suffix.as_str());
            let (min, max) = rule.map_or((1, MAX_REFERENCE_NUMBER), |(_, range)| (range.start, range.end));
            let key = (rule.map(|(owner, _)| owner.sheet), settings.map(|_| target.sheet), prefix);
            if rule.is_some() && suffix.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                if invalid_suffixes.insert(target.sheet) {
                    errors.push(Finding::RangedSuffixStartsWithDigit { sheet: target.sheet });
                }
            } else if !invalid_starts.contains(&key) {
                let result = explicit.remove(&part.ordinal).unwrap_or_else(|| {
                    let slots = has_ranges.then_some((&mut numeric, rule.is_some()));
                    let pool = Pool { limit: max, children, slots };
                    reserve_reference(prefix, suffix, cursors.entry(key).or_insert(min), false, pool, &mut reserved)
                });
                match result {
                    Ok(Some((_, reference))) => proposed = reference,
                    Ok(None) if rule.is_some() => {
                        numbering_errors.push(Finding::RangeFull { part_instance: part.id(), sheet: target.sheet, start: min, end: max })
                    }
                    Ok(None) => numbering_errors.push(Finding::NoAvailableReference { part_instance: part.id() }),
                    Err(reference) => numbering_errors.push(Finding::StartCollision { part_instance: part.id(), reference, sheet: target.sheet }),
                }
            }
        } else if let Some((_, range)) = rule
            && !is_placeholder(part)
            && !ranges::in_range(part.reference(), prefix, range, children)
        {
            errors.push(Finding::OutsideRange {
                part_instance: part.id(),
                reference: part.reference(),
                sheet: target.sheet,
                start: range.start,
                end: range.end,
            });
        }
        rows.push(Row {
            ordinal: part.ordinal,
            part_instance: part.id(),
            symbol: target.unit.id(),
            sheet: target.sheet,
            sheets: target.sheets.clone(),
            occurrence: target.occurrence,
            at: target.at,
            locked: part.designator_locked(),
            current: part.reference(),
            proposed,
        });
    }
    if !options.reset_duplicates {
        // Even an eligible part can get its current number back. Apply skips validation for a no-op.
        let has_renames = rows.iter().any(|row| row.current != row.proposed);
        for (&reference, parts) in &occupied {
            if parts.len() > 1 && (has_renames || parts.iter().any(|part| target_rank.contains_key(&part.ordinal))) {
                errors.push(Finding::DuplicateReference { reference, part_instances: parts.iter().map(|part| part.id()).collect() });
            }
        }
    }
    errors.extend(numbering_errors);
    Preview { rows, errors }
}

/// Bounded numbering pool, with slot tracking enabled only in projects with saved ranges.
struct Pool<'a> {
    limit: usize,
    children: &'a [(usize, usize)],
    slots: Option<(&'a mut ranges::SlotClaims, bool)>,
}

/// Reserve the next valid free name. An explicit start must itself be available; later numbers
/// skip conflicts. The prefix and suffix stay fixed, so length cannot improve as numbers grow.
fn reserve_reference(
    prefix: &str,
    suffix: &str,
    cursor: &mut usize,
    strict_start: bool,
    mut pool: Pool<'_>,
    reserved: &mut BTreeSet<String>,
) -> Result<Option<(usize, String)>, String> {
    *cursor = ranges::skip_children(*cursor, pool.children);
    while *cursor <= pool.limit {
        #[cfg(test)]
        tests::count_work(|work| work.probes += 1);
        let number = *cursor;
        *cursor = ranges::skip_children(number + 1, pool.children);
        let reference = format!("{prefix}{number}{suffix}");
        if check_reference(&reference).is_err() {
            return Ok(None);
        }
        let slot = pool.slots.as_ref().and_then(|_| ranges::displayed_slot(&reference));
        let compatible =
            pool.slots.as_ref().zip(slot).is_none_or(|((claims, ranged), (shown_prefix, shown))| claims.allows(shown_prefix, shown, *ranged));
        if compatible && reserved.insert(reference.clone()) {
            if let Some(((claims, ranged), (shown_prefix, shown))) = pool.slots.as_mut().zip(slot) {
                claims.record(shown_prefix, shown, *ranged);
            }
            return Ok(Some((number, reference)));
        }
        if strict_start {
            return Err(reference);
        }
    }
    Ok(None)
}

/// Produce the same proposal from a resolved scope and settings for review and publication.
fn draft<'a>(project: &'a Project, scope: &Scope, options: &Options) -> Preview<'a> {
    plan(project, &targets(project, scope, options), project.components.values(), options)
}

impl Session {
    /// Resolve the catalog-validated sheet or part-instance scope and options at the current
    /// revision. The two scopes exclude each other. Omitted scope means the whole project,
    /// regardless of the active sheet. The returned revision is preview-only and grants no
    /// Apply authority. Only the separate session-local token authorizes Apply; replacing it
    /// does not touch the authored snapshot or history.
    pub(super) fn preview_annotation(&mut self, params: &Value) -> Result<Value, CommandError> {
        let project = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let scope = match (params.get("sheet").and_then(Value::as_str), params.get("part_instances")) {
            (Some(_), Some(_)) => return Err(CommandError::InvalidParams("annotation scope takes `sheet` or `part_instances`, not both".into())),
            (Some(sheet), None) => Scope::Sheet(project.resolve_sheet(Some(sheet))?),
            (None, Some(parts)) => part_scope(&project, parts)?,
            (None, None) => Scope::Project,
        };
        let options = params.get("options").map(options::parse).transpose().map_err(CommandError::InvalidParams)?.unwrap_or_default();
        options.check_scope(&project, scope.sheet())?;
        let revision = self.revision();
        let token = crate::fresh_id()?;
        let reply = json!({"revision":revision, "token":token, "annotation_preview":draft(&project, &scope, &options)});
        self.annotation_preview = Some(ReviewedPreview { token, revision, scope, options, project });
        Ok(reply)
    }
}
