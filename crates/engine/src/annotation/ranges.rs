//! Authored sheet-local designator limits, inherited by child sheets.
use super::*;
use serde::Deserialize;
use std::sync::Arc;

/// Replace the addressed sheet's saved rules.
pub const SET: &str = "annotate.set_sheet_ranges";
/// Maximum distinct prefix rules (including fallback) on one sheet.
pub const MAX_RANGES: usize = 64;
/// Enough details to locate conflicts without a sheet-pair × prefix response.
const MAX_OVERLAP_DETAILS: usize = 128;

/// Inclusive designator bounds for one prefix, or the fallback for unlisted prefixes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Range {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    pub start: usize,
    pub end: usize,
}

impl<'de> Deserialize<'de> for Range {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RangeObject {
            #[serde(default, deserialize_with = "prefix")]
            prefix: Option<String>,
            start: usize,
            end: usize,
        }

        struct RangeVisitor;

        impl<'de> serde::de::Visitor<'de> for RangeVisitor {
            type Value = Range;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an annotation range object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let raw = RangeObject::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(Range { prefix: raw.prefix, start: raw.start, end: raw.end })
            }
        }

        deserializer.deserialize_map(RangeVisitor)
    }
}

/// Omission means fallback. An explicitly authored null is not a prefix.
fn prefix<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    String::deserialize(de).map(Some)
}

/// Describe the per-sheet range command input for discovery clients.
pub(crate) fn schema() -> Value {
    let bound = json!({"type":"integer","minimum":1,"maximum":MAX_REFERENCE_NUMBER});
    json!({"type":"array","maxItems":MAX_RANGES,"uniqueItems":true,
        "description":"Start must not exceed end. Each prefix, including the fallback (omitted prefix), can appear only once.",
        "items":{"type":"object","additionalProperties":false,"required":["start","end"],
            "properties":{"prefix":{"type":"string","minLength":1,"maxLength":4,"not":{"pattern":"[^A-Z]"}},"start":bound,"end":bound}}})
}

/// Validate individual records; cross-sheet conflicts are review findings, not file errors.
pub(crate) fn check(ranges: &[Range]) -> Result<(), String> {
    if ranges.len() > MAX_RANGES {
        return Err(format!("a sheet can have at most {MAX_RANGES} annotation ranges"));
    }
    let mut prefixes = BTreeSet::new();
    for range in ranges {
        if range.start == 0
            || range.start > range.end
            || range.end > MAX_REFERENCE_NUMBER
            || range.prefix.as_ref().is_some_and(|p| !(1..=4).contains(&p.len()) || !p.bytes().all(|b| b.is_ascii_uppercase()))
            || !prefixes.insert(range.prefix.as_deref())
        {
            return Err("invalid bounds or duplicate prefix in sheet annotation ranges".into());
        }
    }
    Ok(())
}

/// Decode command input and canonicalize the rule order after validation.
pub(crate) fn parse(value: &Value) -> Result<Vec<Range>, String> {
    // JSON Schema integers include integral decimals/exponents. Normalize those at the
    // command boundary only; the native document reader still requires integer tokens.
    let Some(rows) = value.as_array() else {
        return serde_json::from_value::<Vec<Range>>(value.clone()).map_err(|error| error.to_string());
    };
    if rows.len() > MAX_RANGES {
        return Err(format!("a sheet can have at most {MAX_RANGES} annotation ranges"));
    }
    let mut ranges = Vec::with_capacity(rows.len());
    for row in rows {
        let mut row = row.clone();
        if let Some(fields) = row.as_object_mut() {
            for bound in ["start", "end"] {
                if let Some(value) = fields.get_mut(bound)
                    && value.as_u64().is_none()
                    && let Some(number) = value.as_f64().filter(|n| n.fract() == 0.0 && (1.0..=1_000_000.0).contains(n))
                {
                    *value = json!(number.to_string().parse::<u64>().map_err(|error| error.to_string())?);
                }
            }
        }
        ranges.push(serde_json::from_value(row).map_err(|error| error.to_string())?);
    }
    check(&ranges)?;
    ranges.sort_unstable_by(|a, b| a.prefix.cmp(&b.prefix));
    Ok(ranges)
}

impl Project {
    /// Authored rules on this sheet only; inherited rules are resolved during numbering.
    pub fn annotation_ranges(&self) -> &[Range] {
        &self.annotation_ranges
    }

    /// Find the nearest applicable rule. A named prefix beats the fallback within that sheet.
    pub(crate) fn annotation_range(&self, mut sheet: SheetTarget, prefix: &str) -> Option<(SheetTarget, &Range)> {
        loop {
            let record = self.sheets.iter().find(|s| s.sheet_id == sheet.sheet)?;
            if let Some(range) = local_range(&record.annotation_ranges, prefix) {
                return Some((sheet, range));
            }
            sheet = self.parent_sheet(sheet)?;
        }
    }
}

/// An existing or copied part uses one effective pool across all of its units. A unit
/// on an unranged sheet adds no constraint; two distinct effective owners are incompatible.
#[derive(Clone, Copy)]
pub(crate) enum PartRange {
    Owned { owner: SheetTarget, unit_sheet: Uuid },
    Conflict([Uuid; 2]),
}

/// Resolve each part's shared policy with one membership scan and one lookup per sheet/prefix.
/// `parts` may be the source map of a clipboard fragment whose sheets have been remapped.
pub(crate) fn part_ranges(
    project: &Project,
    memberships: impl Iterator<Item = (Uuid, u64)>,
    parts: &BTreeMap<u64, PartInstance>,
) -> BTreeMap<u64, PartRange> {
    let mut result = BTreeMap::new();
    if !has_ranges(project) {
        return result;
    }
    let index = RangeIndex::new(project);
    let mut sheets = BTreeMap::new();
    for (unit_sheet, part) in memberships {
        let Some(prefix) = parts.get(&part).map(|part| part.definition.reference_prefix()) else { continue };
        let target = SheetTarget { project: project.id(), sheet: unit_sheet };
        let owner = sheets.entry((unit_sheet, prefix)).or_insert_with(|| index.effective(target, prefix).map(|(owner, _)| owner));
        if let Some(owner) = *owner {
            let found = result.entry(part).or_insert(PartRange::Owned { owner, unit_sheet });
            if let PartRange::Owned { owner: previous, unit_sheet: first } = *found
                && previous != owner
            {
                *found = PartRange::Conflict([first, unit_sheet]);
            }
        }
    }
    result
}

/// Avoid the membership scan and numbering policy work for unconfigured projects.
pub(crate) fn has_ranges(project: &Project) -> bool {
    project.sheets.iter().any(|sheet| !sheet.annotation_ranges.is_empty())
}

/// Refuse conflicting pools with the shared owner and both unit-sheet IDs.
pub(crate) fn require_owner(policy: Option<PartRange>, part: &PartInstance) -> Result<Option<SheetTarget>, CommandError> {
    match policy {
        None => Ok(None),
        Some(PartRange::Owned { owner, .. }) => Ok(Some(owner)),
        Some(PartRange::Conflict([a, b])) => {
            Err(CommandError::InvalidParams(format!("{} has units on sheets {a} and {b} that use different saved numbering ranges", part.id())))
        }
    }
}

/// Validate retained range claims against their projected memberships and all other displayed
/// references. Register each affected ranged part once, regardless of how many units it has.
pub(crate) fn check_retained_references(project: &Project, policies: &BTreeMap<u64, PartRange>) -> Result<(), CommandError> {
    if policies.is_empty() {
        return Ok(());
    }
    let collision = |prefix, number| CommandError::InvalidParams(format!("number {number} is already in use for {prefix}"));
    let mut claims = SlotClaims::default();
    let index = RangeIndex::new(project);
    let mut pools = BTreeMap::new();
    for (&ordinal, &policy) in policies {
        let Some(part) = project.components.get(&ordinal) else { continue };
        let prefix = part.definition.reference_prefix();
        if let Some(owner) = require_owner(Some(policy), part)?
            && let Some((range, children)) = pools.entry((owner.sheet, prefix)).or_insert_with(|| index.pool(owner, prefix))
        {
            let Some(number) = number_in_range(part.reference(), prefix, range.start, range.end, children) else {
                return Err(CommandError::InvalidParams(format!(
                    "reference {} is outside its saved range {}–{}",
                    part.reference(),
                    range.start,
                    range.end
                )));
            };
            if !claims.allows(prefix, number, true) {
                return Err(collision(prefix, number));
            }
            claims.record(prefix, number, true);
        }
    }
    // Every other part counts as an occupant, even if it has no range or its library
    // prefix differs from its displayed prefix. Unrelated slots are not validated here.
    for part in project.components().filter(|part| !policies.contains_key(&part.ordinal)) {
        if let Some((prefix, number)) = displayed_slot(part.reference())
            && !claims.allows(prefix, number, false)
        {
            return Err(collision(prefix, number));
        }
    }
    Ok(())
}

/// Exact sizes of a supported native representation. Only consecutive range-only edits can
/// reuse these sizes. Undo, reopen and any intervening geometry edit change snapshot identity.
#[derive(Clone, Debug)]
pub(crate) struct NativeBudget {
    snapshot: std::sync::Weak<Project>,
    sheets: BTreeMap<Uuid, usize>,
    total: usize,
}

impl NativeBudget {
    /// Check the native sheet and non-model folder limits, reusing the writer's byte counts
    /// across consecutive range-only edits of the same snapshot.
    fn check(previous: &Arc<Project>, candidate: &Arc<Project>, sheet: usize, prior: Option<&Self>) -> Result<Self, String> {
        use crate::persistence::{DocumentsEncoder, MAX_DOCUMENT_BYTES, MAX_DOCUMENTS_BYTES, annotation_range_bytes};
        let before = &previous.sheets[sheet];
        let after = &candidate.sheets[sheet];
        if let Some(prior) = prior.filter(|prior| prior.snapshot.as_ptr() == Arc::as_ptr(previous))
            && let Some(&before_len) = prior.sheets.get(&before.sheet_id)
        {
            let old = annotation_range_bytes(&before.annotation_ranges)?;
            let new = annotation_range_bytes(&after.annotation_ranges)?;
            let sheet_len = before_len - old + new;
            if sheet_len > MAX_DOCUMENT_BYTES {
                return Err(format!("sheet document exceeds the {} MiB native limit", MAX_DOCUMENT_BYTES / (1024 * 1024)));
            }
            let total = prior.total - old + new;
            if total <= MAX_DOCUMENTS_BYTES {
                let mut sheets = prior.sheets.clone();
                sheets.insert(after.sheet_id, sheet_len);
                return Ok(Self { snapshot: Arc::downgrade(candidate), sheets, total });
            }
            if candidate.part_group_memberships.is_empty() {
                return Err(format!("project documents exceed the {} MiB native limit", MAX_DOCUMENTS_BYTES / (1024 * 1024)));
            }
            // Save can switch to the compact membership representation at this boundary.
        }
        #[cfg(test)]
        super::tests::count_work(|work| work.range_native_encodes += 1);
        let (sheets, total) = DocumentsEncoder::annotation_budget(candidate.clone())?;
        Ok(Self { snapshot: Arc::downgrade(candidate), sheets, total })
    }
}

impl Session {
    /// Replace one addressed sheet's rules as one edit; an empty list removes its own rules.
    pub(crate) fn set_annotation_ranges(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.snapshot().ok_or_else(|| CommandError::Unavailable("Create or open a project first.".into()))?;
        let target = project.resolve_sheet(params["sheet"].as_str())?;
        let ranges = parse(&params["ranges"]).map_err(CommandError::InvalidParams)?;
        let index = project
            .sheets
            .iter()
            .position(|s| s.sheet_id == target.sheet)
            .ok_or_else(|| CommandError::NotFound("unknown annotation sheet".into()))?;
        if project.sheets.get(index).is_some_and(|sheet| *sheet.annotation_ranges == ranges) {
            return Ok(());
        }
        let mut next = (*project).clone();
        Arc::make_mut(&mut next.sheets)[index].annotation_ranges = Arc::new(ranges);
        let next = Arc::new(next);
        let budget = NativeBudget::check(&project, &next, index, self.annotation_range_budget.as_ref()).map_err(CommandError::InvalidParams)?;
        // Range metadata cannot change any topology, allocation watermark or board geometry.
        self.publish_change(next, 0);
        self.annotation_range_budget = Some(budget);
        Ok(())
    }
}

/// Choose the local prefix rule before considering the fallback.
fn local_range<'a>(ranges: &'a [Range], prefix: &str) -> Option<&'a Range> {
    // Command and document readers canonicalize these slices by optional prefix.
    ranges
        .binary_search_by(|rule| rule.prefix.as_deref().cmp(&Some(prefix)))
        .ok()
        .map(|i| &ranges[i])
        .or_else(|| ranges.first().filter(|rule| rule.prefix.is_none()))
}

/// Index the validated tree once for a command, independent of part and prefix counts.
/// A depth-first half-open span gives ancestry without parent walks and a contiguous subtree.
pub(super) struct RangeIndex<'a> {
    parents: BTreeMap<Uuid, Uuid>,
    spans: BTreeMap<Uuid, (usize, usize)>,
    ordered: Vec<&'a crate::sheets::SchematicSheet>,
}

impl<'a> RangeIndex<'a> {
    /// Build a depth-first hierarchy index once per command for ancestry and subtree queries.
    pub(super) fn new(project: &'a Project) -> Self {
        use crate::sheets::SchematicSheet;
        /// Record preorder entry/exit spans for a sheet subtree.
        fn visit<'a>(sheet: &'a SchematicSheet, sheets: &BTreeMap<Uuid, &'a SchematicSheet>, index: &mut RangeIndex<'a>) {
            let start = index.ordered.len();
            index.ordered.push(sheet);
            for block in sheet.subsheets.iter() {
                if let Some(&child) = sheets.get(&block.child) {
                    visit(child, sheets, index);
                }
            }
            index.spans.insert(sheet.sheet_id, (start, index.ordered.len()));
        }

        let sheets: BTreeMap<_, _> = project.sheets.iter().map(|sheet| (sheet.sheet_id, sheet)).collect();
        let parents = project.sheets.iter().flat_map(|sheet| sheet.subsheets.iter().map(|block| (block.child, sheet.sheet_id))).collect();
        let mut index = Self { parents, spans: BTreeMap::new(), ordered: Vec::with_capacity(sheets.len()) };
        for sheet in
            project.sheets.iter().filter(|sheet| !index.parents.contains_key(&sheet.sheet_id)).map(|sheet| sheet.sheet_id).collect::<Vec<_>>()
        {
            visit(sheets[&sheet], &sheets, &mut index);
        }
        index
    }

    /// Find the nearest rule governing `prefix` on `target` or its ancestors.
    fn effective(&self, mut target: SheetTarget, prefix: &str) -> Option<(SheetTarget, &'a Range)> {
        loop {
            let &(position, _) = self.spans.get(&target.sheet)?;
            if let Some(rule) = local_range(&self.ordered[position].annotation_ranges, prefix) {
                return Some((target, rule));
            }
            target.sheet = *self.parents.get(&target.sheet)?;
        }
    }

    fn ancestor(&self, parent: Uuid, child: Uuid) -> bool {
        let (start, end) = self.spans[&parent];
        let (position, _) = self.spans[&child];
        start < position && position < end
    }

    /// Return the owning sheet's rule and merged intervals reserved by its descendants.
    pub(super) fn pool(&self, owner: SheetTarget, prefix: &str) -> Option<(&'a Range, Vec<(usize, usize)>)> {
        let (start, _) = *self.spans.get(&owner.sheet)?;
        Some((local_range(&self.ordered[start].annotation_ranges, prefix)?, self.child_intervals(owner, prefix)))
    }

    fn child_intervals(&self, owner: SheetTarget, prefix: &str) -> Vec<(usize, usize)> {
        let Some(&(start, end)) = self.spans.get(&owner.sheet) else { return Vec::new() };
        #[cfg(test)]
        super::tests::count_work(|work| {
            work.range_pools += 1;
            work.range_pool_descendants += end - start - 1;
        });
        merge_intervals(
            self.ordered[start + 1..end]
                .iter()
                .filter_map(|sheet| local_range(&sheet.annotation_ranges, prefix).map(|range| (range.start, range.end)))
                .collect(),
        )
    }
}

/// Coalesce overlapping or adjacent inclusive intervals into sorted disjoint ranges.
fn merge_intervals(mut intervals: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    intervals.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in intervals {
        if let Some(last) = merged.last_mut()
            && start <= last.1 + 1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

/// Child-owned intervals are reserved from an ancestor's numbering pool.
pub(crate) fn child_intervals(project: &Project, owner: SheetTarget, prefix: &str) -> Vec<(usize, usize)> {
    RangeIndex::new(project).child_intervals(owner, prefix)
}

/// Advance past a reservation in sorted, merged child intervals without probing each number.
pub(super) fn skip_children(number: usize, children: &[(usize, usize)]) -> usize {
    let i = children.partition_point(|&(_, end)| end < number);
    children.get(i).filter(|&&(start, _)| start <= number).map_or(number, |&(_, end)| end + 1)
}

/// Find conflicts in sheet/prefix order. Disjoint envelopes need no per-rule work.
/// Intersect candidate pairs by merging sorted rules, without per-pair allocation.
/// After the first unreported conflict, further work cannot change the verdict.
pub(super) fn conflicts(project: &Project, index: &RangeIndex<'_>) -> Vec<Finding<'static>> {
    let active: Vec<_> = project
        .sheets
        .iter()
        .filter_map(|sheet| {
            let mut bounds = sheet.annotation_ranges.iter().map(|rule| (rule.start, rule.end));
            let first = bounds.next()?;
            let (start, end) = bounds.fold(first, |(lo, hi), (start, end)| (lo.min(start), hi.max(end)));
            Some((sheet.sheet_id, start, end, sheet.annotation_ranges.as_slice()))
        })
        .collect();
    let mut errors = Vec::new();
    for (i, (left, a_start, a_end, rules_a)) in active.iter().enumerate() {
        for (right, b_start, b_end, rules_b) in &active[i + 1..] {
            #[cfg(test)]
            super::tests::count_work(|work| work.range_sheet_pairs += 1);
            if a_end < b_start || b_end < a_start {
                continue;
            }
            let a_is_ancestor = index.ancestor(*left, *right);
            let b_is_ancestor = index.ancestor(*right, *left);
            let fallback_a = rules_a.first().filter(|rule| rule.prefix.is_none());
            let fallback_b = rules_b.first().filter(|rule| rule.prefix.is_none());
            let (mut a, mut b) = (0, 0);
            while a < rules_a.len() || b < rules_b.len() {
                use std::cmp::Ordering;
                let av = rules_a.get(a);
                let bv = rules_b.get(b);
                let order = match (av, bv) {
                    (Some(l), Some(r)) => l.prefix.cmp(&r.prefix),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => break,
                };
                let pair = match order {
                    Ordering::Less => {
                        a += 1;
                        av.zip(fallback_b)
                    }
                    Ordering::Greater => {
                        b += 1;
                        fallback_a.zip(bv)
                    }
                    Ordering::Equal => {
                        a += 1;
                        b += 1;
                        av.zip(bv)
                    }
                };
                #[cfg(test)]
                super::tests::count_work(|work| work.range_rule_pairs += 1);
                let Some((a, b)) = pair else { continue };
                if a.end < b.start
                    || b.end < a.start
                    || (a_is_ancestor && a.start <= b.start && b.end <= a.end)
                    || (b_is_ancestor && b.start <= a.start && a.end <= b.end)
                {
                    continue;
                }
                if errors.len() == MAX_OVERLAP_DETAILS {
                    errors.push(Finding::MoreRangeOverlaps);
                    return errors;
                }
                let relation = if a_is_ancestor || b_is_ancestor { "not_contained" } else { "unrelated" };
                errors.push(Finding::RangeOverlap {
                    sheets: [*left, *right],
                    prefixes: [a.prefix.clone(), b.prefix.clone()],
                    bounds: [[a.start, a.end], [b.start, b.end]],
                    relation,
                });
            }
        }
    }
    errors
}

/// Read the displayed numeric slot, independent of the part's internal storage number.
/// A suffix after the initial digits does not change the slot.
pub(crate) fn displayed_slot(reference: &str) -> Option<(&str, usize)> {
    let prefix_len = reference.bytes().take_while(u8::is_ascii_uppercase).count();
    let (prefix, tail) = reference.split_at(prefix_len);
    let digit_count = tail.bytes().take_while(u8::is_ascii_digit).count();
    (1..=4).contains(&prefix_len).then_some(())?;
    tail.get(..digit_count)?.parse().ok().map(|number| (prefix, number))
}

/// A numeric slot can be shared only when neither displayed reference uses a saved range.
#[derive(Default)]
pub(crate) struct SlotClaims(BTreeMap<String, BTreeMap<usize, bool>>);

impl SlotClaims {
    /// Whether a reference may claim the displayed slot. Exact name uniqueness is separate.
    pub(crate) fn allows(&self, prefix: &str, number: usize, ranged: bool) -> bool {
        !self.0.get(prefix).and_then(|slots| slots.get(&number)).is_some_and(|&previous| previous || ranged)
    }

    /// Record occupancy and retain any ranged claim, even for already-authored conflicts.
    pub(crate) fn record(&mut self, prefix: &str, number: usize, ranged: bool) {
        if let Some(slots) = self.0.get_mut(prefix) {
            *slots.entry(number).or_default() |= ranged;
        } else {
            self.0.insert(prefix.to_owned(), BTreeMap::from([(number, ranged)]));
        }
    }
}

/// A valid displayed prefix can differ from the library prefix after a manual name edit.
pub(crate) fn claims_range(part: &PartInstance, shown_prefix: &str, policy: Option<PartRange>) -> bool {
    part.definition.reference_prefix() == shown_prefix && matches!(policy, Some(PartRange::Owned { .. }))
}

/// Per-prefix storage allocation for a part without an applicable saved range.
pub(crate) struct UnrangedNumbers {
    high: usize,
    next_low: usize,
    internal: Option<BTreeSet<usize>>,
}

impl UnrangedNumbers {
    /// Only projects with saved ranges may reuse lower slots: a ranged part can raise the high-water mark.
    pub(crate) fn new(has_ranges: bool) -> Self {
        Self { high: 0, next_low: 1, internal: has_ranges.then(BTreeSet::new) }
    }

    /// Include numbers held by existing parts or allocated by another pool in this paste.
    pub(crate) fn observe(&mut self, number: usize) {
        self.high = self.high.max(number);
        if let Some(internal) = &mut self.internal {
            internal.insert(number);
        }
    }

    /// Number above the high-water mark first. When reusing lower slots, resume after the last reused slot.
    pub(crate) fn next(&mut self, mut displayed_free: impl FnMut(usize) -> bool) -> Option<usize> {
        while self.high < MAX_REFERENCE_NUMBER {
            self.high += 1;
            if displayed_free(self.high) {
                if let Some(internal) = &mut self.internal {
                    internal.insert(self.high);
                }
                return Some(self.high);
            }
        }
        let internal = self.internal.as_mut()?;
        let number = (self.next_low..=MAX_REFERENCE_NUMBER).find(|n| !internal.contains(n) && displayed_free(*n))?;
        self.next_low = number + 1;
        internal.insert(number);
        Some(number)
    }
}

/// Per-prefix allocator for one placement or batch of pasted parts into a ranged sheet.
/// Displayed slots and unique internal storage numbers are independent.
pub(crate) struct PlacementNumbers {
    start: usize,
    end: usize,
    children: Vec<(usize, usize)>,
    shown: BTreeSet<usize>,
    internal: BTreeSet<usize>,
    cursor: usize,
    internal_cursor: usize,
}

impl PlacementNumbers {
    /// Build occupancy once for a ranged destination and prefix, even for a many-part paste.
    pub(crate) fn new(project: &Project, sheet: SheetTarget, prefix: &str) -> Option<Self> {
        let (owner, range) = project.annotation_range(sheet, prefix)?;
        let children = child_intervals(project, owner, prefix);
        let mut shown = BTreeSet::new();
        let mut internal = BTreeSet::new();
        for part in project.components() {
            if part.definition.reference_prefix() == prefix {
                internal.insert(part.reference_number);
            }
            if let Some((p, n)) = displayed_slot(part.reference())
                && p == prefix
            {
                shown.insert(n);
            }
        }
        Some(Self { start: range.start, end: range.end, children, shown, internal, cursor: range.start, internal_cursor: 1 })
    }

    /// Reserve a free display slot in the authored range, then use a distinct storage number
    /// if a manually named part already holds that internal number.
    pub(crate) fn next(&mut self, prefix: &str) -> Result<(usize, String), CommandError> {
        let mut number = skip_children(self.cursor, &self.children);
        while number <= self.end {
            if self.shown.insert(number) {
                self.cursor = number + 1;
                return Ok((self.reserve_internal(number)?, format!("{prefix}{number}")));
            }
            number = skip_children(number + 1, &self.children);
        }
        Err(CommandError::CapExceeded(format!("no free {prefix} designator in range {}–{}", self.start, self.end)))
    }

    /// Preserve a pasted designator only when its numeric slot belongs to this sheet's pool.
    pub(crate) fn preserve(&mut self, prefix: &str, reference: &str, internal: usize) -> Result<usize, CommandError> {
        let Some(n) = number_in_range(reference, prefix, self.start, self.end, &self.children) else {
            return Err(CommandError::InvalidParams(format!("reference {reference} is outside the destination's annotation range")));
        };
        if !self.shown.insert(n) {
            return Err(CommandError::InvalidParams(format!("number {n} is already in use for {prefix}")));
        }
        self.reserve_internal(internal)
    }

    /// Include a manually named part pasted earlier in the same batch under a different library prefix.
    pub(crate) fn observe_slot(&mut self, slot: usize) {
        self.shown.insert(slot);
    }

    /// Include a part allocated from another pool earlier in the same paste batch.
    pub(crate) fn observe_internal(&mut self, number: usize) {
        self.internal.insert(number);
    }

    /// Internal numbers are unique per library prefix, but need not equal what the user sees.
    fn reserve_internal(&mut self, preferred: usize) -> Result<usize, CommandError> {
        if self.internal.insert(preferred) {
            return Ok(preferred);
        }
        let free = (self.internal_cursor..=MAX_REFERENCE_NUMBER)
            .find(|number| self.internal.insert(*number))
            .ok_or_else(|| CommandError::CapExceeded("no unused internal reference number for placement".into()))?;
        self.internal_cursor = free + 1;
        Ok(free)
    }
}

/// Check the shown reference against the rule and its descendant reservations.
pub(crate) fn in_range(reference: &str, prefix: &str, range: &Range, children: &[(usize, usize)]) -> bool {
    number_in_range(reference, prefix, range.start, range.end, children).is_some()
}

/// Extract a matching displayed number within bounds and outside the child reservations.
fn number_in_range(reference: &str, prefix: &str, start: usize, end: usize, children: &[(usize, usize)]) -> Option<usize> {
    let (p, n) = displayed_slot(reference)?;
    (p == prefix && (start..=end).contains(&n) && skip_children(n, children) == n).then_some(n)
}

/// Simulate a full sheet without allocating a document-sized fixture. The diagnostic must
/// name the same limit the cached edit enforces, even when the project has ample room.
#[test]
fn range_command_reports_the_native_sheet_limit() {
    use crate::persistence::MAX_DOCUMENT_BYTES;
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let snapshot = session.snapshot().unwrap();
    let sheet = snapshot.sheets[0].sheet_id;
    session.annotation_range_budget =
        Some(NativeBudget { snapshot: Arc::downgrade(&snapshot), sheets: BTreeMap::from([(sheet, MAX_DOCUMENT_BYTES)]), total: MAX_DOCUMENT_BYTES });
    let params = json!({"sheet":sheet,"ranges":[{"start":1,"end":1}],"expected_revision":session.revision()});
    let expected = format!("sheet document exceeds the {} MiB native limit", MAX_DOCUMENT_BYTES / (1024 * 1024));
    assert!(matches!(session.apply(SET, &params), Err(CommandError::InvalidParams(message)) if message == expected));
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
}
