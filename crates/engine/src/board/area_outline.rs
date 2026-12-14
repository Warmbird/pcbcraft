//! Rectangular board regions. Geometry and edits are independent of the owner and its rules.
use crate::schematic::Point;
use serde::{Deserialize, Serialize};

/// Which part of an object's axis-aligned bounds must lie in the closed region.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Containment {
    Center,
    Entire,
}

/// Opposite corners, in board nanometres.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outline {
    pub min: Point,
    pub max: Point,
}

impl Outline {
    /// Reshape without mutating the original on a reversed, collapsed or off-sheet edit.
    pub fn rectangle(min: Point, max: Point) -> Result<Self, String> {
        super::outline::Outline::rectangle(min, max)?;
        Ok(Self { min, max })
    }

    /// Move both corners together, rejecting overflow before testing coordinate limits.
    pub fn translated(self, delta: Point) -> Result<Self, String> {
        let shift = |p: Point| -> Result<Point, String> {
            let x_nm = p.x_nm.checked_add(delta.x_nm).ok_or("Region x overflow")?;
            let y_nm = p.y_nm.checked_add(delta.y_nm).ok_or("Region y overflow")?;
            Ok(Point { x_nm, y_nm })
        };
        Self::rectangle(shift(self.min)?, shift(self.max)?)
    }

    /// Test an object's bounds, including points exactly on the outline.
    pub fn contains(self, [x0, y0, x1, y1]: [f64; 4], mode: Containment) -> bool {
        let inside = |x: f64, y: f64| {
            x >= self.min.x_nm as f64 && x <= self.max.x_nm as f64 && y >= self.min.y_nm as f64 && y <= self.max.y_nm as f64
        };
        match mode {
            Containment::Center => inside(x0.midpoint(x1), y0.midpoint(y1)),
            Containment::Entire => inside(x0, y0) && inside(x1, y1),
        }
    }
}
