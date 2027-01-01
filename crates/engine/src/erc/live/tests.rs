use super::*;
use crate::{CONNECT_PINS, DELETE_SYMBOL, DELETE_WIRE, DRAW_WIRE, MOVE_SYMBOL, PLACE_SYMBOL, Session, SheetTarget, erc::run, no_connect};
use serde_json::{Value, json};

/// A small deterministic generator, so every sequence can be replayed from its seed.
struct Rng(u64);

impl Rng {
    /// The next value of a xorshift64* sequence.
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A value below `bound`, or zero when `bound` is zero.
    fn below(&mut self, bound: usize) -> usize {
        if bound == 0 { 0 } else { (self.next() % bound as u64) as usize }
    }

    /// A grid point inside a 300 mm square around the origin.
    fn point(&mut self) -> Value {
        let step = 5_080_000_i64;
        json!({"x_nm": (self.below(60) as i64 - 30) * step, "y_nm": (self.below(60) as i64 - 30) * step})
    }
}

/// A fixture built through shared commands: `sheets` sheets with `parts` resistors on each.
fn fixture(sheets: usize, parts: usize) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for n in 1..sheets {
        s.apply(crate::sheets::CREATE_SHEET, &json!({"name":format!("Sheet {n}"),"expected_revision":s.revision()})).unwrap();
    }
    let targets = s.project().unwrap().sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
    for sheet in targets {
        for i in 0..parts as i64 {
            let mut params =
                json!({"definition":"resistor","x_nm":(i % 8) * 25_400_000,"y_nm":(i / 8) * 25_400_000,"expected_revision":s.revision()});
            if sheets > 1 {
                params["sheet"] = json!(sheet.id());
            }
            s.apply(PLACE_SYMBOL, &params).unwrap();
        }
    }
    s
}

/// Apply one random edit through the shared commands, naming the sheet only when there are
/// several. Edits that a command refuses leave the project unchanged, which is a case the live check must handle too. Returns whether it applied.
fn edit(s: &mut Session, rng: &mut Rng, names: bool) -> bool {
    let Some(p) = s.snapshot() else { return false };
    let targets = p.sheets().map(|sheet| sheet.target).collect::<Vec<SheetTarget>>();
    let sheet = targets[rng.below(targets.len())];
    let Some(view) = p.for_sheet(sheet) else { return false };
    let symbols = view.symbols();
    let wires = view.wires();
    let revision = s.revision();
    let terminal = |rng: &mut Rng| {
        let symbol = symbols.get(rng.below(symbols.len()))?;
        let terminals = symbol.terminals();
        terminals.get(rng.below(terminals.len())).copied()
    };
    let choice = rng.below(if names { 12 } else { 10 });
    let (command, mut params) = match choice {
        0 => (
            PLACE_SYMBOL,
            json!({"definition":"resistor","sheet":sheet.id(),"x_nm":rng.point()["x_nm"],"y_nm":rng.point()["y_nm"],"expected_revision":revision}),
        ),
        1 | 2 => {
            let Some(from) = terminal(rng) else { return false };
            (DRAW_WIRE, json!({"from":from.inspect(),"to":rng.point(),"bends":[],"sheet":sheet.id(),"expected_revision":revision}))
        }
        3 => {
            let (Some(from), Some(to)) = (terminal(rng), terminal(rng)) else { return false };
            (CONNECT_PINS, json!({"from":from.inspect(),"to":to.inspect(),"sheet":sheet.id(),"expected_revision":revision}))
        }
        4 => {
            let Some(symbol) = symbols.get(rng.below(symbols.len())) else { return false };
            (DELETE_SYMBOL, json!({"symbol":symbol.id(),"sheet":sheet.id(),"expected_revision":revision}))
        }
        5 => {
            let Some(wire) = wires.get(rng.below(wires.len())) else { return false };
            (DELETE_WIRE, json!({"wire":wire.id(),"sheet":sheet.id(),"expected_revision":revision}))
        }
        6 => {
            let Some(target) = terminal(rng).and_then(|terminal| p.no_connect_target(terminal)) else { return false };
            (no_connect::SET, json!({"target":target,"marked":rng.below(3) != 0,"expected_revision":revision}))
        }
        7 => {
            let Some(symbol) = symbols.get(rng.below(symbols.len())) else { return false };
            let at = rng.point();
            (MOVE_SYMBOL, json!({"symbol":symbol.id(),"sheet":sheet.id(),"x_nm":at["x_nm"],"y_nm":at["y_nm"],"expected_revision":revision}))
        }
        8 => ("edit.undo", json!({})),
        9 => ("edit.redo", json!({})),
        10 => {
            let at = rng.point();
            let name = ["VIN", "GND", "SDA"][rng.below(3)];
            (
                crate::net_labels::ADD,
                json!({"name":name,"style":"global","sheet":sheet.id(),"x_nm":at["x_nm"],"y_nm":at["y_nm"],"expected_revision":revision}),
            )
        }
        _ => {
            let Some(label) = view.net_labels().get(rng.below(view.net_labels().len())) else { return false };
            (crate::net_labels::DELETE, json!({"id":format!("net-label-{}", label.id),"sheet":sheet.id(),"expected_revision":revision}))
        }
    };
    if targets.len() == 1
        && let Some(fields) = params.as_object_mut()
    {
        fields.remove("sheet");
    }
    s.apply(command, &params).is_ok()
}

/// Run `steps` seeded random edits; after every edit the live report must equal a fresh full run
/// byte for byte. Returns how many edits applied and how the no-connect checks ran.
fn replay(mut s: Session, seed: u64, steps: usize, names: bool) -> (usize, no_connect::Runs) {
    let mut rng = Rng(seed);
    let mut live = Live::default();
    let mut applied = 0;
    for step in 0..steps {
        if edit(&mut s, &mut rng, names) {
            applied += 1;
        }
        let p = s.project().unwrap();
        let incremental = serde_json::to_string(&live.run(p, s.revision())).unwrap();
        let full = serde_json::to_string(&run(p, s.revision())).unwrap();
        assert_eq!(incremental, full, "seed {seed}, step {step}");
    }
    (applied, live.no_connect_runs())
}

/// The done test: seeded 1,000-edit sequences on one- and three-sheet fixtures. After every
/// edit the live findings equal a fresh full run, and most edits use the affected set. Only
/// undoing a sheet's creation changes the sheet list, which runs in full.
#[test]
fn random_edit_sequences_match_a_full_run_after_every_edit() {
    for (seed, sheets) in [(0x5eed_0001_u64, 1), (0x5eed_0002, 3), (0x5eed_0003, 3)] {
        let (applied, runs) = replay(fixture(sheets, 6), seed, 1_000, false);
        assert!(applied >= 300, "seed {seed}: only {applied} edits applied");
        assert_eq!(runs.full + runs.incremental, 1_000, "seed {seed}");
        assert!(runs.incremental >= 900, "seed {seed}: only {} incremental checks", runs.incremental);
    }
}

/// With names added and removed at random, unproven edits run in full and the findings still
/// equal a fresh full run after every edit.
#[test]
fn random_sequences_with_names_fall_back_and_still_match() {
    let (applied, runs) = replay(fixture(2, 6), 0x5eed_0004, 1_000, true);
    assert!(applied >= 300, "only {applied} edits applied");
    assert!(runs.full > 1);
    assert_eq!(runs.full + runs.incremental, 1_000);
}

/// Active and stale ERC waivers on pin, wire-end and marker findings match a full run byte for
/// byte while keeping incremental no-connect reuse across waiver and circuit edits.
#[test]
fn waivers_match_a_full_run_across_incremental_edits() {
    let mut s = fixture(1, 2);
    let pin0 = s.project().unwrap().symbols()[0].terminals()[0];
    let pin1 = s.project().unwrap().symbols()[0].terminals()[1];
    let other0 = s.project().unwrap().symbols()[1].terminals()[0];
    let at = s.project().unwrap().terminal_position(pin0).unwrap();
    s.apply(
        DRAW_WIRE,
        &json!({
            "from": pin0.inspect(),
            "to": {"x_nm": at.x_nm - 10_160_000, "y_nm": at.y_nm},
            "bends": [],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();

    let mut live = Live::default();
    let check_parity = |live: &mut Live, s: &Session| {
        let p = s.project().unwrap();
        let incremental = serde_json::to_string(&live.run(p, s.revision())).unwrap();
        let full = serde_json::to_string(&run(p, s.revision())).unwrap();
        assert_eq!(incremental, full);
    };
    check_parity(&mut live, &s);

    let baseline = run(s.project().unwrap(), s.revision());
    let nc = baseline.no_connect().unwrap();
    let pin_key = nc.findings.iter().find(|f| f.target.terminal == pin1.number()).unwrap().key.clone();
    let wire_key = nc.wire_findings[0].key.clone();

    s.apply(crate::erc::waivers::WAIVE, &json!({"finding": {"key": pin_key}, "reason": "unused pin", "expected_revision": s.revision()})).unwrap();
    check_parity(&mut live, &s);
    s.apply(crate::erc::waivers::WAIVE, &json!({"finding": {"key": wire_key}, "reason": "open stub", "expected_revision": s.revision()})).unwrap();
    check_parity(&mut live, &s);

    // Connect another pin to the waived stub's net so the wire waiver becomes stale (Changed).
    s.apply(CONNECT_PINS, &json!({"from": other0.inspect(), "to": pin0.inspect(), "expected_revision": s.revision()})).unwrap();
    check_parity(&mut live, &s);

    // Undo and redo both preserve byte-for-byte parity with a full run.
    s.apply("edit.undo", &json!({})).unwrap();
    check_parity(&mut live, &s);
    s.apply("edit.redo", &json!({})).unwrap();
    check_parity(&mut live, &s);

    let runs = live.no_connect_runs();
    assert_eq!(runs.full, 1);
    assert_eq!(runs.incremental, 5);
}

/// Live ERC with explicit `Severities` matches `erc::run_with` byte-for-byte across lone global
/// label levels and waivers.
#[test]
fn live_run_with_matches_full_run_for_lone_global_label_severities() {
    use crate::erc::{Severities, Severity, run_with};

    let mut s = fixture(1, 1);
    let sheet = s.project().unwrap().sheet_target().id();
    s.apply(
        crate::net_labels::ADD,
        &json!({"sheet": sheet, "name": "SPARE", "style": "global", "x_nm": 0, "y_nm": 25_400_000, "expected_revision": s.revision()}),
    )
    .unwrap();

    let mut live = Live::default();
    for level in [Severity::Ignore, Severity::Warning, Severity::Error] {
        let severities = Severities { lone_global_label: level };
        let p = s.project().unwrap();
        assert_eq!(
            serde_json::to_string(&live.run_with(p, s.revision(), true, severities)).unwrap(),
            serde_json::to_string(&run_with(p, s.revision(), true, severities)).unwrap(),
        );
    }

    s.apply(
        crate::erc::waivers::WAIVE,
        &json!({"finding": {"key": "lone_global_label/SPARE"}, "reason": "spare bus", "expected_revision": s.revision()}),
    )
    .unwrap();
    for level in [Severity::Ignore, Severity::Warning, Severity::Error] {
        let severities = Severities { lone_global_label: level };
        let p = s.project().unwrap();
        assert_eq!(
            serde_json::to_string(&live.run_with(p, s.revision(), true, severities)).unwrap(),
            serde_json::to_string(&run_with(p, s.revision(), true, severities)).unwrap(),
        );
    }
}
