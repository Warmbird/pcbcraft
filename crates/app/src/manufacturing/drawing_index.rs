//! Packed drawing bounds, built once when a Manufacturing archive is opened.
use pcbcraft_engine::{board::fabrication::review::Mark, schematic::Point};

const MAX_PAINT_MARKS: usize = 4_096;
const MAX_QUERY_NODES: usize = 8_192;

#[derive(Clone, Copy, Debug)]
enum Children {
    Pair(usize, usize),
    Mark(usize),
}

#[derive(Debug)]
struct Node {
    bounds: [Point; 2],
    children: Children,
}

#[derive(Debug, Default)]
pub(super) struct Index(Vec<Node>);

impl Index {
    /// Split on the longest axis. Leaves retain their original paint ordinal.
    pub(super) fn new(marks: &[Mark]) -> Self {
        let mut items: Vec<_> = marks.iter().enumerate().map(|(index, mark)| (index, mark.bounds())).collect();
        let mut index = Self::default();
        if !items.is_empty() {
            index.pack(&mut items);
        }
        index
    }

    /// Pack descendants before their parent so the root always ends the array.
    fn pack(&mut self, items: &mut [(usize, [Point; 2])]) -> usize {
        let (mut low, mut high) = (items[0].1[0], items[0].1[1]);
        for (_, [a, b]) in &items[1..] {
            low.x_nm = low.x_nm.min(a.x_nm);
            low.y_nm = low.y_nm.min(a.y_nm);
            high.x_nm = high.x_nm.max(b.x_nm);
            high.y_nm = high.y_nm.max(b.y_nm);
        }
        let children = if items.len() == 1 {
            Children::Mark(items[0].0)
        } else {
            let x = high.x_nm - low.x_nm >= high.y_nm - low.y_nm;
            let mid = items.len() / 2;
            items.select_nth_unstable_by_key(mid, |(i, [a, b])| (if x { a.x_nm + b.x_nm } else { a.y_nm + b.y_nm }, *i));
            let (left, right) = items.split_at_mut(mid);
            Children::Pair(self.pack(left), self.pack(right))
        };
        let i = self.0.len();
        self.0.push(Node { bounds: [low, high], children });
        i
    }

    /// Return only complete selections. At Fit on a large layer refuse the draw,
    /// leaving a zoom notice instead of a misleading partial plot.
    pub(super) fn collect(&self, intersects: impl Fn([Point; 2]) -> bool) -> Option<Vec<usize>> {
        let mut selected = Vec::new();
        let Some(root) = self.0.len().checked_sub(1) else { return Some(selected) };
        let mut stack = vec![root];
        let mut visits = 0;
        while let Some(i) = stack.pop() {
            if visits == MAX_QUERY_NODES {
                return None;
            }
            visits += 1;
            let node = &self.0[i];
            if !intersects(node.bounds) {
                continue;
            }
            match node.children {
                Children::Pair(left, right) => stack.extend([right, left]),
                Children::Mark(index) => {
                    if selected.len() == MAX_PAINT_MARKS {
                        return None;
                    }
                    selected.push(index);
                }
            }
        }
        selected.sort_unstable();
        Some(selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zoomed window does not traverse all offscreen marks; Fit cannot publish a partial plot.
    #[test]
    fn drawing_queries_prune_offscreen_marks_and_bound_fit() {
        let marks: Vec<_> = (0..16_384).map(|x| Mark::Stroke { ends: [Point { x_nm: x * 1_000, y_nm: 0 }; 2], diameter_nm: 10 }).collect();
        let index = Index::new(&marks);
        let visits = std::cell::Cell::new(0);
        let selected = index.collect(|[a, b]| {
            visits.set(visits.get() + 1);
            a.x_nm <= 8_002_000 && b.x_nm >= 8_000_000
        });
        assert_eq!(selected, Some(vec![8_000, 8_001, 8_002]));
        assert!(visits.get() < 64);
        assert_eq!(index.collect(|_| true), None);
    }
}
