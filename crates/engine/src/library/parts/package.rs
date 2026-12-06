//! Physical package choices with logical-terminal maps when a symbol is present.
use super::{Reference, codec::terminal_map};
use crate::{board::definition::MAX_PADS, library::MAX_TERMINALS, schematic::SymbolDefinition};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
/// One package option owns an exact footprint and its optional logical-terminal map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub name: String,
    pub footprint: Reference,
    #[serde(deserialize_with = "terminal_map")]
    pub mapping: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unconnected_pads: Vec<String>,
}
impl Package {
    /// Check syntax and exclusive pad ownership even before its symbol/footprint is available.
    /// The terminal and pad limits are those of symbols and footprints; size errors name the field, limit and observed count.
    pub fn validate(&self) -> Result<(), String> {
        crate::library::check_text("package name", &self.name, 64)?;
        self.footprint.validate()?;
        if self.mapping.len() > MAX_TERMINALS {
            return Err(format!("A package's `mapping` holds at most {MAX_TERMINALS} terminal entries, not {}.", self.mapping.len()));
        }
        if self.unconnected_pads.len() > MAX_PADS {
            return Err(format!("A package's `unconnected_pads` holds at most {MAX_PADS} pads, not {}.", self.unconnected_pads.len()));
        }
        let mut pads = BTreeSet::new();
        for (terminal, numbers) in &self.mapping {
            crate::library::check_pin_number(terminal)?;
            if numbers.is_empty() || numbers.len() > MAX_PADS {
                return Err(format!("A package's `mapping` for terminal {terminal} requires 1–{MAX_PADS} pads, not {}.", numbers.len()));
            }
            for pad in numbers {
                crate::library::check_pin_number(pad)?;
                if !pads.insert(pad) {
                    return Err(format!("Pad {pad} is mapped more than once."));
                }
            }
        }
        for pad in &self.unconnected_pads {
            crate::library::check_pin_number(pad)?;
            if !pads.insert(pad) {
                return Err(format!("Pad {pad} cannot be both mapped and unconnected, or repeated."));
            }
        }
        if pads.len() > MAX_PADS {
            return Err(format!("A package has at most {MAX_PADS} pads, not {}.", pads.len()));
        }
        Ok(())
    }
    /// Require the exact footprint, every logical terminal and every physical pad, without inference.
    /// A terminal or pad mismatch names the missing and unknown IDs, so callers can correct the map.
    pub fn validate_definitions(&self, symbol: &SymbolDefinition, footprint: &crate::board::definition::FootprintDefinition) -> Result<(), String> {
        let terminals: BTreeSet<&str> = symbol.pins.iter().map(|pin| pin.number.as_str()).collect();
        self.validate_with_terminals(&terminals, footprint)
    }

    /// Validate against a caller-shared terminal set so multi-package parts do not rebuild it per package.
    pub(crate) fn validate_with_terminals(
        &self,
        terminals: &BTreeSet<&str>,
        footprint: &crate::board::definition::FootprintDefinition,
    ) -> Result<(), String> {
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
        };
        let meter = crate::library::sources::WorkMeter::unlimited();
        let mut future = std::pin::pin!(self.validate_definitions_cooperative(terminals, footprint, &meter));
        match future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(result) => result,
            Poll::Pending => Err("Synchronous package validation did not complete.".into()),
        }
    }

    /// Work-metered package validation: checks the exact same invariants as [`Self::validate_definitions`]
    /// while yielding between bounded chunks of terminals and pads.
    pub(crate) async fn validate_definitions_cooperative(
        &self,
        terminals: &BTreeSet<&str>,
        footprint: &crate::board::definition::FootprintDefinition,
        meter: &crate::library::sources::WorkMeter,
    ) -> Result<(), String> {
        crate::library::check_text("package name", &self.name, 64)?;
        self.footprint.validate()?;
        if self.mapping.len() > MAX_TERMINALS {
            return Err(format!("A package's `mapping` holds at most {MAX_TERMINALS} terminal entries, not {}.", self.mapping.len()));
        }
        if self.unconnected_pads.len() > MAX_PADS {
            return Err(format!("A package's `unconnected_pads` holds at most {MAX_PADS} pads, not {}.", self.unconnected_pads.len()));
        }
        let mut pads = BTreeSet::new();
        let mut pending = 0usize;
        for (terminal, numbers) in &self.mapping {
            crate::library::check_pin_number(terminal)?;
            if numbers.is_empty() || numbers.len() > MAX_PADS {
                return Err(format!("A package's `mapping` for terminal {terminal} requires 1–{MAX_PADS} pads, not {}.", numbers.len()));
            }
            pending += 1;
            for pad in numbers {
                crate::library::check_pin_number(pad)?;
                if !pads.insert(pad.as_str()) {
                    return Err(format!("Pad {pad} is mapped more than once."));
                }
                pending += 1;
                if pending >= 32 {
                    meter.charge(pending).await;
                    pending = 0;
                }
            }
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
        }
        for pad in &self.unconnected_pads {
            crate::library::check_pin_number(pad)?;
            if !pads.insert(pad.as_str()) {
                return Err(format!("Pad {pad} cannot be both mapped and unconnected, or repeated."));
            }
            pending += 1;
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
        }
        if pending > 0 {
            meter.charge(pending).await;
            pending = 0;
        }
        if pads.len() > MAX_PADS {
            return Err(format!("A package has at most {MAX_PADS} pads, not {}.", pads.len()));
        }
        if self.footprint != (Reference { library: footprint.library.clone(), id: footprint.id.clone(), revision: footprint.revision }) {
            return Err("Package footprint identity/revision does not match.".into());
        }
        let mut mapped = BTreeSet::new();
        for terminal in self.mapping.keys() {
            mapped.insert(terminal.as_str());
            pending += 1;
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
        }
        if pending > 0 {
            meter.charge(pending).await;
            pending = 0;
        }
        if mapped != *terminals {
            return Err(format!("Package must map every symbol terminal exactly once{}.", mismatch("terminal", terminals, &mapped)));
        }
        let mut footprint_pads = BTreeSet::new();
        for pad in &footprint.pads {
            footprint_pads.insert(pad.number.as_str());
            pending += 1;
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
        }
        if pending > 0 {
            meter.charge(pending).await;
        }
        if pads != footprint_pads {
            return Err(format!(
                "Package must account for every footprint pad, mapped or explicitly unconnected{}.",
                mismatch("pad", &footprint_pads, &pads)
            ));
        }
        Ok(())
    }
}

/// Most IDs named in one mismatch message; the rest are summarized by count.
const MAX_NAMED_IDS: usize = 8;

/// Describe how `given` differs from `expected` as "; missing <kind> …; unknown <kind> …",
/// naming at most [`MAX_NAMED_IDS`] IDs per list in natural order. Equal sets give "".
fn mismatch(kind: &str, expected: &BTreeSet<&str>, given: &BTreeSet<&str>) -> String {
    let mut text = String::new();
    for (label, ids) in [("missing", expected.difference(given)), ("unknown", given.difference(expected))] {
        let mut ids: Vec<&str> = ids.copied().collect();
        if ids.is_empty() {
            continue;
        }
        ids.sort_by(|a, b| crate::authoring::natural_cmp(a, b));
        let more = ids.len().saturating_sub(MAX_NAMED_IDS);
        ids.truncate(MAX_NAMED_IDS);
        let plural = if ids.len() + more == 1 { "" } else { "s" };
        text.push_str(&format!("; {label} {kind}{plural} {}", ids.join(", ")));
        if more > 0 {
            text.push_str(&format!(" and {more} more"));
        }
    }
    text
}
