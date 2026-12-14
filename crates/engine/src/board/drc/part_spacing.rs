//! Plan-view distances for the part-group matrix, shared by both DRC paths.
use super::{BoardView, Findings, Kind, Violation, courtyard::Courtyard, placement};
use crate::{
    board::{geometry::Contour, rules::PartSpacing, view::FootprintView},
    part_groups::part_instance_key,
    schematic::Point,
};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Copy, Default)]
struct Limits {
    same: i64,
    opposite: i64,
}

struct Part {
    id: String,
    reference: String,
    groups: Vec<Uuid>,
    limits: BTreeMap<Uuid, Limits>,
    bottom: bool,
    contours: Vec<Contour>,
}

#[derive(Default)]
pub(super) struct Check {
    matrix: BTreeMap<Uuid, Vec<(Uuid, Limits)>>,
    parts: Vec<Part>,
    first: usize,
    offset: usize,
}

impl Check {
    pub(super) fn capture(&mut self, view: BoardView<'_>, fp: &FootprintView<'_>, rows: &[PartSpacing]) {
        if rows.is_empty() {
            return;
        }
        let Some(key) = part_instance_key(&fp.component) else { return };
        let groups = view.project().part_group_memberships().groups_of(key);
        if self.matrix.is_empty() {
            for row in rows {
                let limits = Limits { same: row.same_side_nm, opposite: row.opposite_side_nm };
                self.matrix.entry(row.class_a).or_default().push((row.class_b, limits));
                if row.class_a != row.class_b {
                    self.matrix.entry(row.class_b).or_default().push((row.class_a, limits));
                }
            }
        }
        // Resolve overlapping memberships once per placement, not once per candidate pair.
        let mut limits = BTreeMap::<Uuid, Limits>::new();
        for group in groups {
            if let Some(neighbours) = self.matrix.get(group) {
                for &(other, rule) in neighbours {
                    let entry = limits.entry(other).or_default();
                    entry.same = entry.same.max(rule.same);
                    entry.opposite = entry.opposite.max(rule.opposite);
                }
            }
        }
        if limits.is_empty() {
            return;
        }
        let contours = if let Some(courtyard) = Courtyard::capture(fp) {
            courtyard.contours()
        } else if let Some([x, y, right, bottom]) = placement::copper_bounds(fp) {
            vec![Contour::quadrilateral([(x, y), (right, y), (right, bottom), (x, bottom)].map(|(x_nm, y_nm)| Point { x_nm, y_nm }))]
        } else {
            vec![Contour::quadrilateral([fp.position; 4])]
        };
        self.parts.push(Part {
            id: fp.id.clone(),
            reference: fp.reference.to_string(),
            groups: groups.to_vec(),
            limits,
            bottom: fp.bottom,
            contours,
        });
    }

    /// Visit the strict upper triangle once, even for multiply classified parts.
    pub(super) fn step(&mut self, budget: usize, found: &mut Findings) -> bool {
        for _ in 0..budget {
            let j = self.first + 1 + self.offset;
            if j >= self.parts.len() {
                return true;
            }
            let a = &self.parts[self.first];
            let b = &self.parts[j];
            if j + 1 == self.parts.len() {
                self.first += 1;
                self.offset = 0;
            } else {
                self.offset += 1;
            }
            let limit = b
                .groups
                .iter()
                .filter_map(|group| a.limits.get(group))
                .map(|rule| if a.bottom == b.bottom { rule.same } else { rule.opposite })
                .max()
                .unwrap_or(0);
            if limit == 0 {
                continue;
            }
            let mut closest = None;
            let mut gap = limit as f64;
            for left in &a.contours {
                for right in &b.contours {
                    let distance = left.gap(right).max(0.0);
                    if distance < gap {
                        gap = distance;
                        closest = Some((left, right));
                    }
                }
            }
            if let Some((left, right)) = closest {
                found.push(Violation {
                    kind: Kind::PartSpacing,
                    message: format!("Part spacing {} to {}: {} of {} mm", a.reference, b.reference, gap / 1e6, limit as f64 / 1e6),
                    at: left.gap_midpoint(right),
                    items: vec![a.id.clone(), b.id.clone()],
                    nets: Vec::new(),
                });
            }
        }
        false
    }
}
