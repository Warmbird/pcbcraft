//! Standalone named pad-stack template library items (`pcbcraft-pad-stack/1`).
//!
//! A pad-stack template defines reusable pad land geometry, copper binding, hole/slot opening,
//! and optional per-layer overrides (`PadStack`). Position, rotation and pad number belong to
//! each referencing pad, not to the template.
use super::{
    Reference,
    codec::{decode, encode, header},
};
use crate::{
    board::{
        definition::{CopperBinding, PadShape, RectPad, Source},
        padstack::PadStack,
        slot::PlatedSlot,
    },
    schematic::Point,
};
use serde::{Deserialize, Serialize};

#[cfg(test)]
thread_local! {
    pub(crate) static ENCODE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Versioned standalone named pad-stack template format.
pub const PAD_STACK_FORMAT: &str = "pcbcraft-pad-stack/1";

/// Keep the canonical JSON encoding compact when no corner rounding is set.
fn zero(value: &i64) -> bool {
    *value == 0
}

/// A present slot field must contain actual slot geometry, never JSON `null`.
fn present_slot<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<PlatedSlot>, D::Error> {
    PlatedSlot::deserialize(deserializer).map(Some)
}

/// An immutable named pad-stack template library item.
///
/// Footprint pads reference this item by `(library, id, revision)` while retaining their own
/// `number`, `center` and `rotation`. Referenced pads carry the resolved template geometry so
/// offline rendering, DRC and fabrication need no external lookup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PadStackTemplate {
    pub format: String,
    pub library: String,
    pub id: String,
    pub revision: u32,
    pub name: String,
    pub license: String,
    pub source: Source,
    pub width_nm: i64,
    pub height_nm: i64,
    pub shape: PadShape,
    pub copper: CopperBinding,
    /// Physical corner radius; omitted/zero for rectangles, ovals and circles.
    #[serde(default, skip_serializing_if = "zero")]
    pub corner_radius_nm: i64,
    /// Diameter of a circular plated drill; present only for all-copper through-hole stacks.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub drill_nm: Option<i64>,
    /// Finished plated obround hole, anchored at the pad center.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_slot")]
    pub plated_slot: Option<PlatedSlot>,
    /// Optional per-layer copper and process aperture overrides.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub pad_stack: Option<Box<PadStack>>,
}

impl PadStackTemplate {
    /// Read a bounded native pad-stack template and refuse any non-canonical or invalid geometry.
    pub fn read(text: &str) -> Result<Self, String> {
        let record: Self = decode(text)?;
        record.validate()?;
        Ok(record)
    }

    /// Return the immutable address `(library, id, revision)`, independent of file paths.
    pub fn reference(&self) -> Reference {
        Reference { library: self.library.clone(), id: self.id.clone(), revision: self.revision }
    }

    /// Return the tuple key used by project-pinned maps.
    pub(crate) fn key(&self) -> crate::board::definition::Key {
        (self.library.clone(), self.id.clone(), self.revision)
    }

    /// Build a synthetic origin-anchored pad to share the exact physical geometry validation
    /// rules with footprint pads.
    fn synthetic_pad(&self) -> RectPad {
        RectPad {
            number: "1".into(),
            center: Point { x_nm: 0, y_nm: 0 },
            width_nm: self.width_nm,
            height_nm: self.height_nm,
            rotation: 0,
            shape: self.shape.clone(),
            copper: self.copper,
            corner_radius_nm: self.corner_radius_nm,
            drill_nm: self.drill_nm,
            plated_slot: self.plated_slot,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: self.pad_stack.clone(),
            pad_stack_template: None,
            process: None,
        }
    }

    /// Validate header metadata, provenance and physical pad-stack geometry.
    pub fn validate(&self) -> Result<(), String> {
        header(&self.format, PAD_STACK_FORMAT, &self.reference(), &self.name, &self.license)?;
        for (name, text, limit) in [
            ("source kind", &self.source.kind, 64),
            ("source reference", &self.source.reference, 2048),
            ("source locator", &self.source.locator, 1024),
        ] {
            crate::library::check_text(name, text, limit)?;
        }
        if !self.synthetic_pad().valid() {
            return Err("Invalid pad-stack template dimensions, hole/slot enclosure or per-layer overrides.".into());
        }
        Ok(())
    }

    /// Return whether `pad`'s template-governed physical geometry matches this template exactly.
    /// Position (`center`), `rotation` and `number` belong to the pad, not the template.
    pub fn matches_pad(&self, pad: &RectPad) -> bool {
        pad.width_nm == self.width_nm
            && pad.height_nm == self.height_nm
            && pad.shape == self.shape
            && pad.copper == self.copper
            && pad.corner_radius_nm == self.corner_radius_nm
            && pad.drill_nm == self.drill_nm
            && pad.plated_slot == self.plated_slot
            && pad.opposite_copper.is_none()
            && pad.pad_stack == self.pad_stack
    }

    /// Bind `pad` to this template and copy all template-governed geometry onto `pad`.
    /// The pad's `number`, `center` and `rotation` are preserved.
    pub fn apply_to_pad(&self, pad: &mut RectPad) {
        pad.width_nm = self.width_nm;
        pad.height_nm = self.height_nm;
        pad.shape = self.shape.clone();
        pad.copper = self.copper;
        pad.corner_radius_nm = self.corner_radius_nm;
        pad.drill_nm = self.drill_nm;
        pad.plated_slot = self.plated_slot;
        pad.opposite_copper = None;
        pad.pad_stack = self.pad_stack.clone();
        pad.pad_stack_template = Some(self.reference());
    }

    /// Write canonical pretty JSON with a trailing newline after validation.
    pub fn encode(&self) -> Result<String, String> {
        #[cfg(test)]
        ENCODE_CALLS.set(ENCODE_CALLS.get() + 1);
        self.validate()?;
        encode(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand};
    use serde_json::{Value, json};

    /// IPC-named 2.00 mm circular pad with 1.20 mm plated through-hole (`c200h120`).
    fn c200h120() -> Value {
        json!({
            "format": PAD_STACK_FORMAT,
            "library": "padstack-demo",
            "id": "c200h120",
            "revision": 1,
            "name": "Circular 2.00 mm pad, 1.20 mm drill (c200h120)",
            "license": "MIT OR Apache-2.0",
            "source": {"kind": "original", "reference": "IPC-7351B / IPC-SM-782A", "locator": "tests"},
            "width_nm": 2_000_000,
            "height_nm": 2_000_000,
            "shape": "circle",
            "copper": "all_copper",
            "drill_nm": 1_200_000
        })
    }

    #[test]
    fn canonical_pad_stack_templates_round_trip_byte_for_byte() {
        let simple = PadStackTemplate::read(&c200h120().to_string()).unwrap();
        let text = simple.encode().unwrap();
        assert_eq!(PadStackTemplate::read(&text).unwrap(), simple);
        assert_eq!(PadStackTemplate::read(&text).unwrap().encode().unwrap(), text);
        assert!(text.ends_with("}\n"));

        let mut layered = simple.clone();
        layered.revision = 2;
        layered.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride {
                layer: CopperSelector::Opposite,
                feature: LayerFeature::Shape {
                    land: OffsetLand {
                        geometry: LandGeometry {
                            width_nm: 2_200_000,
                            height_nm: 2_200_000,
                            rotation: 0,
                            shape: PadShape::Circle,
                            corner_radius_nm: 0,
                        },
                        offset: Point { x_nm: 0, y_nm: 0 },
                    },
                },
            }],
            mounting_mask: None,
            opposite_mask: None,
            mounting_paste: Some(LayerFeature::Omitted),
            opposite_paste: None,
            ..PadStack::default()
        }));
        let layered_text = layered.encode().unwrap();
        assert_eq!(PadStackTemplate::read(&layered_text).unwrap(), layered);
        assert_eq!(PadStackTemplate::read(&layered_text).unwrap().encode().unwrap(), layered_text);
    }

    #[test]
    fn apply_and_match_preserve_pad_placement_fields() {
        let template = PadStackTemplate::read(&c200h120().to_string()).unwrap();
        let mut pad = RectPad {
            number: "A1".into(),
            center: Point { x_nm: 1_270_000, y_nm: -2_540_000 },
            width_nm: 500_000,
            height_nm: 500_000,
            rotation: 90,
            shape: PadShape::Rectangle,
            copper: CopperBinding::ComponentSide,
            corner_radius_nm: 0,
            drill_nm: None,
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: None,
            pad_stack_template: None,
            process: None,
        };
        assert!(!template.matches_pad(&pad));
        template.apply_to_pad(&mut pad);
        assert_eq!(pad.number, "A1");
        assert_eq!(pad.center, Point { x_nm: 1_270_000, y_nm: -2_540_000 });
        assert_eq!(pad.rotation, 90);
        assert_eq!(pad.pad_stack_template, Some(template.reference()));
        assert!(template.matches_pad(&pad));
        assert!(pad.valid());

        // Changing any template-governed field breaks the match.
        pad.drill_nm = Some(1_250_000);
        assert!(!template.matches_pad(&pad));
    }

    #[test]
    fn copper_binding_requires_exactly_its_opening() {
        let slot = json!({"width_nm": 800_000, "length_nm": 1_200_000, "rotation_mdeg": 0});
        for (copper, absent, drilled, slotted) in [("component_side", true, false, false), ("all_copper", false, true, true)] {
            let mut base = c200h120();
            base["copper"] = json!(copper);
            base.as_object_mut().unwrap().remove("drill_nm");

            assert_eq!(PadStackTemplate::read(&base.to_string()).is_ok(), absent, "{copper} omitted opening");

            let mut null_drill = base.clone();
            null_drill["drill_nm"] = Value::Null;
            assert!(PadStackTemplate::read(&null_drill.to_string()).is_err(), "{copper} explicit null drill_nm must be refused");

            let mut null_slot = base.clone();
            null_slot["plated_slot"] = Value::Null;
            assert!(PadStackTemplate::read(&null_slot.to_string()).is_err(), "{copper} explicit null plated_slot must be refused");

            let mut with_drill = base.clone();
            with_drill["drill_nm"] = json!(1_200_000);
            assert_eq!(PadStackTemplate::read(&with_drill.to_string()).is_ok(), drilled, "{copper} with drill_nm");

            let mut with_slot = base.clone();
            with_slot["plated_slot"] = slot.clone();
            assert_eq!(PadStackTemplate::read(&with_slot.to_string()).is_ok(), slotted, "{copper} with plated_slot");

            let mut with_both = with_drill;
            with_both["plated_slot"] = slot.clone();
            assert!(PadStackTemplate::read(&with_both.to_string()).is_err(), "{copper} with both drill_nm and plated_slot must be refused");
        }
    }

    #[test]
    fn invalid_and_non_canonical_pad_stack_templates_are_refused() {
        let cases = [
            ("wrong format", {
                let mut v = c200h120();
                v["format"] = json!(PAD_STACK_FORMAT.replace("/1", "/2"));
                v
            }),
            ("zero revision", {
                let mut v = c200h120();
                v["revision"] = json!(0);
                v
            }),
            ("drill exceeds land", {
                let mut v = c200h120();
                v["drill_nm"] = json!(2_000_000);
                v
            }),
            ("smd with drill", {
                let mut v = c200h120();
                v["copper"] = json!("component_side");
                v
            }),
            ("non-square circle", {
                let mut v = c200h120();
                v["height_nm"] = json!(1_800_000);
                v
            }),
            ("null pad_stack", {
                let mut v = c200h120();
                v["pad_stack"] = Value::Null;
                v
            }),
            ("empty pad_stack", {
                let mut v = c200h120();
                v["pad_stack"] = json!({});
                v
            }),
            ("unknown field", {
                let mut v = c200h120();
                v["extra"] = json!(true);
                v
            }),
        ];
        for (label, value) in cases {
            assert!(PadStackTemplate::read(&value.to_string()).is_err(), "{label} should be refused");
        }
    }
}
