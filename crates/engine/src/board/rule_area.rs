//! Named board-level copper clearance minimums, separate from footprint keepouts.
use super::area_outline::{Containment, Outline};
use crate::schematic::MAX_CENTER_NM;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Both objects must qualify on at least one common selected copper layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleArea {
    pub id: Uuid,
    pub name: String,
    pub outline: Outline,
    pub layers: Vec<Uuid>,
    pub containment: Containment,
    pub clearance_nm: i64,
}

/// The winning area replaces inherited spacing, subject to object-local floors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Explanation<'a> {
    pub clearance_nm: i64,
    pub area: Option<&'a RuleArea>,
}

impl Explanation<'_> {
    /// A pad's explicit requirement remains a hard minimum on either side of a pair.
    pub(super) fn with_floor(self, floor: i64) -> Self {
        if floor > self.clearance_nm { Self { clearance_nm: floor, area: None } } else { self }
    }
}

/// Resolve the strongest applicable area. Equal area values use the lowest stable ID.
pub(super) fn resolve<'a>(areas: &'a [RuleArea], base: i64, a: ([f64; 4], &[Uuid]), b: ([f64; 4], &[Uuid])) -> Explanation<'a> {
    let area = areas
        .iter()
        .filter(|area| {
            area.outline.contains(a.0, area.containment)
                && area.outline.contains(b.0, area.containment)
                && area.layers.iter().any(|layer| a.1.contains(layer) && b.1.contains(layer))
        })
        .min_by_key(|area| (std::cmp::Reverse(area.clearance_nm), area.id));
    Explanation { clearance_nm: area.map_or(base, |area| area.clearance_nm), area }
}

/// Check the area list independently of stackup availability during decoding.
pub(super) fn validate(areas: &[RuleArea]) -> Result<(), String> {
    if areas.len() > 64 {
        return Err("At most 64 board rule areas are supported.".into());
    }
    let mut ids = BTreeSet::new();
    for area in areas {
        Outline::rectangle(area.outline.min, area.outline.max)?;
        if area.id.is_nil() || !ids.insert(area.id) || area.name.trim().is_empty() || area.name.chars().count() > 128 {
            return Err("Rule areas require distinct non-nil IDs and names of 1 to 128 characters.".into());
        }
        let mut layers = BTreeSet::new();
        if area.layers.is_empty() || area.layers.len() > 64 || area.layers.iter().any(|id| id.is_nil() || !layers.insert(id)) {
            return Err("A rule area needs 1 to 64 distinct copper layers.".into());
        }
        if !(0..=MAX_CENTER_NM).contains(&area.clearance_nm) {
            return Err("Rule area clearance is outside the supported board range.".into());
        }
    }
    Ok(())
}

/// Never let a topology change silently disable a saved rule.
pub(crate) fn check_layers(areas: &[RuleArea], setup: Option<&super::setup::BoardSetup>) -> Result<(), String> {
    if !areas.is_empty() {
        let order = setup.map(super::padstack::copper_order).unwrap_or_default();
        if areas.iter().flat_map(|area| &area.layers).any(|layer| !order.contains(layer)) {
            return Err("Rule area names an unknown copper layer.".into());
        }
    }
    Ok(())
}

/// A complete replacement; empty clears the board's areas.
pub(crate) fn parse(value: &Value) -> Result<Vec<RuleArea>, String> {
    let areas: Vec<RuleArea> = serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    validate(&areas)?;
    Ok(areas)
}

/// Contract for the optional pcb.set_rules parameter.
pub(crate) fn schema() -> Value {
    let coord = json!({"type":"integer","minimum":-MAX_CENTER_NM,"maximum":MAX_CENTER_NM});
    let point = json!({"type":"object","additionalProperties":false,"required":["x_nm","y_nm"],"properties":{"x_nm":coord,"y_nm":coord}});
    let id = crate::non_nil_uuid_schema();
    json!({"type":"array","maxItems":64,"items":{
        "type":"object","additionalProperties":false,"required":["id","name","outline","layers","containment","clearance_nm"],
        "properties":{
            "id":id,"name":{"type":"string","minLength":1,"maxLength":128},
            "outline":{"type":"object","additionalProperties":false,"required":["min","max"],"properties":{"min":point,"max":point}},
            "layers":{"type":"array","items":id,"minItems":1,"maxItems":64,"uniqueItems":true},
            "containment":{"enum":["center","entire"]},"clearance_nm":{"type":"integer","minimum":0,"maximum":MAX_CENTER_NM}
        }
    }})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::Point;

    /// Closed boundaries, overlap tie-breaking and movement use the same geometry as DRC.
    #[test]
    fn board_rule_area_overlap_and_translation() {
        let min = Point { x_nm: 0, y_nm: 0 };
        let max = Point { x_nm: 10, y_nm: 10 };
        let outline = Outline::rectangle(min, max).unwrap();
        assert!(Outline::rectangle(max, min).is_err());
        assert!(outline.translated(Point { x_nm: i64::MAX, y_nm: 0 }).is_err());
        let layer = Uuid::from_u128(1);
        let area = |id| RuleArea {
            id: Uuid::from_u128(id),
            name: format!("Area {id}"),
            layers: vec![layer],
            outline,
            containment: Containment::Entire,
            clearance_nm: 300_000,
        };
        let mut areas = [area(3), area(2)];
        let object = ([0., 0., 10., 10.], &[layer][..]);
        assert_eq!(resolve(&areas, 0, object, object).area, Some(&areas[1]));
        assert_eq!(resolve(&areas, 300_000, object, object).area, Some(&areas[1]));
        let reduced = resolve(&areas, 500_000, object, object).with_floor(400_000);
        assert_eq!(reduced, Explanation { clearance_nm: 400_000, area: None });
        areas[1].outline = outline.translated(max).unwrap();
        assert_eq!(resolve(&areas, 0, object, object).area, Some(&areas[0]));
        assert!(validate(&[area(2), area(2)]).is_err());
    }
}
