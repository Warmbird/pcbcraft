//! CPU projection of the shared stable-ID board difference. No renderer or editor session.

use pcbcraft_engine::{
    board::{
        diff::{BoardDiff, Change, MAX_REPORTED_CHANGES, ObjectChange, ObjectKind},
        drawing::Drawing,
        view::BoardView,
    },
    schematic::Point,
};
use tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;
const PADDING: f64 = 16.0;

// Same change palette as the desktop overlay; PNG has no desktop theme dependency.
const BACKGROUND: [u8; 3] = [23, 28, 36];
const ADDED: [u8; 3] = [73, 218, 169];
const REMOVED: [u8; 3] = [255, 118, 150];
const CHANGED: [u8; 3] = [255, 208, 94];
const PREVIOUS: [u8; 3] = [175, 126, 52];

fn opaque([r, g, b]: [u8; 3]) -> Color {
    Color::from_rgba8(r, g, b, 255)
}

#[derive(PartialEq, Eq)]
enum Geometry<'a> {
    Track { points: [Point; 2], width_nm: i64 },
    Via { at: Point, diameter_nm: i64, drill_nm: i64 },
    Path { points: &'a [Point], closed: bool, width_nm: i64 },
    Zone { points: &'a [Point], holes: &'a [Vec<Point>] },
}

impl<'a> Geometry<'a> {
    /// Resolve only the rows in the shared report, by both kind and UUID.
    fn find(view: BoardView<'a>, drawings: &'a [Drawing], row: &ObjectChange) -> Result<Self, String> {
        let id = row.id;
        let missing = || format!("missing geometry for {:?} {id}", row.kind);
        Ok(match row.kind {
            ObjectKind::Track => {
                let tracks = view.tracks();
                let t = tracks.binary_search_by_key(&id, |t| t.id).ok().and_then(|at| tracks.get(at)).ok_or_else(missing)?;
                Self::Track { points: [t.start, t.end], width_nm: t.width_nm }
            }
            ObjectKind::Via => {
                let vias = view.vias();
                let v = vias.binary_search_by_key(&id, |v| v.id).ok().and_then(|at| vias.get(at)).ok_or_else(missing)?;
                Self::Via { at: v.at, diameter_nm: v.diameter_nm, drill_nm: v.drill_nm }
            }
            ObjectKind::Drawing => {
                let d = drawings.binary_search_by_key(&id, |d| d.id).ok().and_then(|at| drawings.get(at)).ok_or_else(missing)?;
                Self::Path { points: &d.points, closed: d.closed, width_nm: d.stroke_nm.unwrap_or(0) }
            }
            ObjectKind::Zone => {
                let zones = view.zones();
                let z = zones.binary_search_by_key(&id, |z| z.id).ok().and_then(|at| zones.get(at)).ok_or_else(missing)?;
                Self::Zone { points: &z.points, holes: &z.holes }
            }
        })
    }

    /// Fit and paint the same contours, keeping every zone hole separate from its outline.
    fn contours(&self) -> impl Iterator<Item = (&[Point], i64)> {
        let (outer, width, holes): (&[Point], i64, &[Vec<Point>]) = match self {
            Self::Track { points, width_nm } => (points, *width_nm, &[]),
            Self::Via { at, diameter_nm, .. } => (std::slice::from_ref(at), *diameter_nm, &[]),
            Self::Path { points, width_nm, .. } => (points, *width_nm, &[]),
            Self::Zone { points, holes } => (points, 0, holes),
        };
        std::iter::once((outer, width)).chain(holes.iter().map(|ring| (ring.as_slice(), 0)))
    }

    /// Paint opaque marks on the common frame; hold thin strokes and via rims at one pixel.
    fn paint(&self, frame: Frame, color: Color, image: &mut Pixmap) {
        let mut paint = Paint { anti_alias: false, ..Paint::default() };
        paint.set_color(color);
        if let Self::Via { at, diameter_nm, drill_nm } = self {
            let mut builder = PathBuilder::new();
            let (x, y) = frame.pixel(*at);
            let outer = (frame.pixels(*diameter_nm) * 0.5).max(1.0);
            let hole = (frame.pixels(*drill_nm) * 0.5).min(outer - 1.0);
            builder.push_circle(x, y, outer);
            if hole > 0.0 {
                builder.push_circle(x, y, hole);
            }
            if let Some(path) = builder.finish() {
                image.fill_path(&path, &paint, FillRule::EvenOdd, Transform::identity(), None);
            }
            return;
        }
        let closed = matches!(self, Self::Path { closed: true, .. } | Self::Zone { .. });
        for (points, width_nm) in self.contours() {
            frame.stroke_contour(image, &paint, points, width_nm, closed);
        }
    }
}

#[derive(Clone, Copy)]
struct Frame {
    center_x: f64,
    center_y: f64,
    scale: f64,
}

impl Frame {
    fn stroke_contour(self, image: &mut Pixmap, paint: &Paint<'_>, points: &[Point], width_nm: i64, closed: bool) {
        let Some((first, rest)) = points.split_first() else { return };
        let mut builder = PathBuilder::new();
        let (x, y) = self.pixel(*first);
        let (mut left, mut right, mut top, mut bottom) = (x, x, y, y);
        builder.move_to(x, y);
        for point in rest {
            let (x, y) = self.pixel(*point);
            left = left.min(x);
            right = right.max(x);
            top = top.min(y);
            bottom = bottom.max(y);
            builder.line_to(x, y);
        }
        if closed {
            builder.close();
        }
        if let Some(path) = builder.finish() {
            let stroke = Stroke { width: self.pixels(width_nm).max(1.0), line_cap: LineCap::Butt, line_join: LineJoin::Round, ..Stroke::default() };
            image.stroke_path(&path, paint, &stroke, Transform::identity(), None);
        }
        // A butt cap can round both ends to the same pixel edge, and projected vertices
        // can even coincide. Guarantee one pixel at the center of a subpixel centerline.
        if right - left < 1.0
            && bottom - top < 1.0
            && let Some(pixel) = Rect::from_xywh(((left + right) * 0.5).floor(), ((top + bottom) * 0.5).floor(), 1.0, 1.0)
        {
            image.fill_rect(pixel, paint, Transform::identity(), None);
        }
    }

    /// Fit both revisions with one transform and room for physical stroke widths. Keep the
    /// transform in f64 until screen coordinates so that large absolute offsets do not erase detail.
    fn fit<'a, 'geom: 'a>(shapes: impl Iterator<Item = &'a Geometry<'geom>>) -> Self {
        let (mut left, mut top) = (f64::INFINITY, f64::INFINITY);
        let (mut right, mut bottom) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for (points, width_nm) in shapes.flat_map(Geometry::contours) {
            let radius = width_nm as f64 * 0.5;
            for point in points {
                let (x, y) = (point.x_nm as f64, point.y_nm as f64);
                left = left.min(x - radius);
                right = right.max(x + radius);
                top = top.min(y - radius);
                bottom = bottom.max(y + radius);
            }
        }
        if !left.is_finite() {
            return Self { center_x: 0.0, center_y: 0.0, scale: 1.0 };
        }
        let scale = ((f64::from(WIDTH) - 2.0 * PADDING) / (right - left).max(1.0)).min((f64::from(HEIGHT) - 2.0 * PADDING) / (bottom - top).max(1.0));
        Self { center_x: (left + right) * 0.5, center_y: (top + bottom) * 0.5, scale }
    }

    fn pixel(self, point: Point) -> (f32, f32) {
        let x = (point.x_nm as f64 - self.center_x) * self.scale + f64::from(WIDTH) * 0.5;
        let y = (point.y_nm as f64 - self.center_y) * self.scale + f64::from(HEIGHT) * 0.5;
        (x as f32, y as f32)
    }

    fn pixels(self, distance_nm: i64) -> f32 {
        (distance_nm as f64 * self.scale) as f32
    }
}

/// Paint prior/removed marks underneath current changes, preserving report order within each pass.
/// Never return an image of a truncated report: it would silently omit objects.
pub(crate) fn render(before: BoardView<'_>, after: BoardView<'_>, report: &BoardDiff) -> Result<Vec<u8>, String> {
    if report.truncated {
        return Err(format!("comparison PNG is limited to {MAX_REPORTED_CHANGES} object changes; use JSON comparison for totals"));
    }
    let drawings = report.changes.iter().any(|row| row.kind == ObjectKind::Drawing);
    let old_drawings = if drawings { before.drawings() } else { Vec::new() };
    let new_drawings = if drawings { after.drawings() } else { Vec::new() };
    let mut past = Vec::new();
    let mut current = Vec::new();
    for row in &report.changes {
        match &row.change {
            Change::Removed { .. } => past.push((Geometry::find(before, &old_drawings, row)?, REMOVED)),
            Change::Added { .. } => current.push((Geometry::find(after, &new_drawings, row)?, ADDED)),
            Change::Changed { .. } => {
                let old = Geometry::find(before, &old_drawings, row)?;
                let new = Geometry::find(after, &new_drawings, row)?;
                if old != new {
                    past.push((old, PREVIOUS));
                }
                current.push((new, CHANGED));
            }
        }
    }
    let frame = Frame::fit(past.iter().chain(&current).map(|(shape, _)| shape));
    let mut image = Pixmap::new(WIDTH, HEIGHT).ok_or("could not allocate comparison picture")?;
    image.fill(opaque(BACKGROUND));
    for (shape, color) in past.into_iter().chain(current) {
        shape.paint(frame, opaque(color), &mut image);
    }
    image.encode_png().map_err(|error| format!("could not encode comparison PNG: {error}"))
}
