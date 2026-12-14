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

/// An area is credited only if it raised the otherwise applicable minimum.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Explanation<'a> {
    pub clearance_nm: i64,
    pub area: Option<&'a RuleArea>,
}

/// Resolve the strongest applicable minimum. Equal area values use the lowest stable ID.
pub(super) fn resolve<'a>(
    areas: &'a [RuleArea],
    base: i64,
    a: ([f64; 4], &[Uuid]),
    b: ([f64; 4], &[Uuid]),
) -> Explanation<'a> {
    let area = areas
        .iter()
        .filter(|area| {
            area.clearance_nm > base
                && area.outline.contains(a.0, area.containment)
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
