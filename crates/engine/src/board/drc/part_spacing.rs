//! Plan-view distances for the part-group matrix, shared by both DRC paths.
use super::{BoardView, Findings, Kind, Violation, courtyard::Courtyard, placement};
use crate::{
    board::{geometry::Contour, rules::PartSpacing, view::FootprintView},
    part_groups::part_instance_key,
    schematic::Point,
};
use uuid::Uuid;

struct Part {
    id: String,
    reference: String,
    groups: Vec<Uuid>,
    bottom: bool,
    contours: Vec<Contour>,
}

#[derive(Default)]
pub(super) struct Check {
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
        if !rows.iter().any(|row| groups.contains(&row.class_a) || groups.contains(&row.class_b)) {
            return;
        }
        let contours = if let Some(courtyard) = Courtyard::capture(fp) {
            courtyard.contours()
        } else if let Some([x, y, right, bottom]) = placement::copper_bounds(fp) {
            vec![Contour::quadrilateral([(x, y), (right, y), (right, bottom), (x, bottom)].map(|(x_nm, y_nm)| Point { x_nm, y_nm }))]
        } else {
            vec![Contour::polygon(vec![fp.position].into(), 0)]
        };
        self.parts.push(Part { id: fp.id.clone(), reference: fp.reference.to_string(), groups: groups.to_vec(), bottom: fp.bottom, contours });
    }

    /// Visit the strict upper triangle once, even for multiply classified parts.
    pub(super) fn step(&mut self, budget: usize, rows: &[PartSpacing], found: &mut Findings) -> bool {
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
            let limit = rows
                .iter()
                .filter(|row| {
                    (a.groups.contains(&row.class_a) && b.groups.contains(&row.class_b))
                        || (a.groups.contains(&row.class_b) && b.groups.contains(&row.class_a))
                })
                .map(|row| if a.bottom == b.bottom { row.same_side_nm } else { row.opposite_side_nm })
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
