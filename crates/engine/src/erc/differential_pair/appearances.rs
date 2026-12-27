//! Join retained and waived logical-terminal findings to their placed pins. Walk placements once,
//! then walk each relevant unit once in unit-ID order (the cross-probing contract).

use super::PolarityFinding;
use crate::{Project, SheetTarget, erc::waivers, no_connect::Appearance};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub(super) enum Target {
    Report(usize),
    Waived(usize),
}

#[derive(Default)]
pub(super) struct Collector {
    rows: BTreeMap<u64, BTreeMap<String, Vec<Target>>>,
    sheet: usize,
    symbol: usize,
    units: BTreeMap<(u64, String), (usize, usize)>,
    current: Option<(usize, usize)>,
    pin: usize,
    /// If several rows request a pin, reuse its coordinates and charge each copy to the budget.
    emitting: Option<(Appearance, usize)>,
    #[cfg(test)]
    pub(super) inspected: usize,
    #[cfg(test)]
    pub(super) transformed: usize,
}

impl Collector {
    pub(super) fn request(&mut self, component: u64, terminal: &str, target: Target) {
        self.rows.entry(component).or_default().entry(terminal.to_owned()).or_default().push(target);
    }

    pub(super) fn step(&mut self, project: &Project, findings: &mut [PolarityFinding], waived: &mut [waivers::Waived]) -> bool {
        if self.rows.is_empty() {
            return true;
        }
        if let Some(sheet) = project.sheets.get(self.sheet) {
            if let Some(symbol) = sheet.symbols.get(self.symbol) {
                if self.rows.contains_key(&symbol.component) {
                    self.units.insert((symbol.component, symbol.unit_id().to_owned()), (self.sheet, self.symbol));
                }
                self.symbol += 1;
            } else {
                self.sheet += 1;
                self.symbol = 0;
            }
            return false;
        }
        let Some((sheet, index)) = self.current else {
            self.current = self.units.pop_first().map(|(_, location)| location);
            self.pin = 0;
            return self.current.is_none();
        };
        let sheet = &project.sheets[sheet];
        let symbol = &sheet.symbols[index];
        let Some(pin) = symbol.unit_definition().pins().get(self.pin) else {
            self.current = None;
            return false;
        };
        #[cfg(test)]
        if self.emitting.is_none() {
            self.inspected += 1;
        }
        if let Some(rows) = self.rows[&symbol.component].get(&pin.number) {
            let (appearance, next) = self.emitting.get_or_insert_with(|| {
                #[cfg(test)]
                {
                    self.transformed += 1;
                }
                (
                    Appearance {
                        sheet: SheetTarget { project: project.id(), sheet: sheet.sheet_id },
                        symbol: symbol.id(),
                        at: pin.placed_position(symbol.position, symbol.turns(), symbol.is_mirrored()),
                    },
                    0,
                )
            });
            match rows[*next] {
                Target::Report(row) => findings[row].appearances.push(appearance.clone()),
                Target::Waived(row) => {
                    if let waivers::Finding::DifferentialPairPolarity(finding) = &mut waived[row].finding {
                        finding.appearances.push(appearance.clone());
                    } else {
                        debug_assert!(false, "waived appearance target must be DifferentialPairPolarity");
                    }
                }
            }
            *next += 1;
            if *next < rows.len() {
                return false;
            }
            self.emitting = None;
        }
        self.pin += 1;
        false
    }
}
