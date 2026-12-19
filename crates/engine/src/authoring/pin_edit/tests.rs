use super::*;
use crate::authoring::{Action, Session};
use crate::schematic::ElectricalType;

/// Pins of one unit keyed by terminal number, with their primitive IDs.
fn pins(objects: &BTreeMap<u64, Primitive>) -> BTreeMap<String, (u64, Primitive)> {
    objects
        .iter()
        .filter_map(|(id, primitive)| match primitive {
            Primitive::Pin { number, .. } => Some((number.clone(), (*id, primitive.clone()))),
            _ => None,
        })
        .collect()
}

/// Copy a pin with another name and electrical type, keeping its number and geometry.
fn renamed(primitive: &Primitive, label: &str, kind: ElectricalType) -> Primitive {
    let mut primitive = primitive.clone();
    if let Primitive::Pin { name, electrical_type, .. } = &mut primitive {
        *name = Some(label.into());
        *electrical_type = kind;
    }
    primitive
}

/// Copy a pin under another terminal number and position.
fn numbered(primitive: &Primitive, label: &str, y_nm: i64) -> Primitive {
    let mut primitive = primitive.clone();
    if let Primitive::Pin { number, at, .. } = &mut primitive {
        *number = label.into();
        at.y_nm = y_nm;
    }
    primitive
}

/// A changed, an added and a deleted pin form one revision and one Undo step.
#[test]
fn edit_pins_changes_adds_and_deletes_pins_as_one_undo_step() {
    let mut session = Session::new(Item::new(Kind::Symbol).unwrap(), true).unwrap();
    let before = session.snapshot();
    let unit = before.unit.clone();
    let current = pins(&before.objects);
    let (first, pin) = current["1"].clone();
    let (second, _) = current["2"].clone();
    let changes = vec![
        PinChange::Replace { unit: unit.clone(), object: first, primitive: renamed(&pin, "IN+", ElectricalType::Input) },
        PinChange::Insert { unit: unit.clone(), primitive: numbered(&pin, "3", 7_620_000) },
        PinChange::Delete { unit: unit.clone(), object: second },
    ];
    let revision = session.revision();
    session.execute(revision, Action::EditPins { changes }).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let after = pins(&session.snapshot().objects);
    assert_eq!(after.keys().map(String::as_str).collect::<Vec<_>>(), ["1", "3"]);
    let Primitive::Pin { name, electrical_type, .. } = &after["1"].1 else { panic!("pin expected") };
    assert_eq!((name.as_deref(), *electrical_type), (Some("IN+"), ElectricalType::Input));
    session.execute(session.revision(), Action::Undo).unwrap();
    assert_eq!(session.snapshot().objects, before.objects, "one Undo restores every pin");
}

/// Renumbering, non-pin rows, repeated pins, unknown units and footprints are refused unchanged.
#[test]
fn edit_pins_refuses_renumbering_and_invalid_rows() {
    let mut session = Session::new(Item::new(Kind::Symbol).unwrap(), true).unwrap();
    let item = session.snapshot();
    let unit = item.unit.clone();
    let (first, pin) = pins(&item.objects)["1"].clone();
    let line = Primitive::Line { from: crate::schematic::Point { x_nm: 0, y_nm: 0 }, to: crate::schematic::Point { x_nm: 1_270_000, y_nm: 0 } };
    let refused = [
        (vec![PinChange::Replace { unit: unit.clone(), object: first, primitive: numbered(&pin, "9", 0) }], "Renumber"),
        (vec![PinChange::Insert { unit: unit.clone(), primitive: line }], "only hold pins"),
        (vec![PinChange::Delete { unit: unit.clone(), object: first }, PinChange::Delete { unit: unit.clone(), object: first }], "repeated"),
        (vec![PinChange::Delete { unit: "missing".into(), object: first }], "Unknown symbol unit"),
        (Vec::new(), "Choose 1"),
    ];
    for (changes, message) in refused {
        let error = session.execute(session.revision(), Action::EditPins { changes }).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
    assert_eq!(session.snapshot(), item, "refusals leave the document unchanged");
    let mut footprint = Session::new(Item::new(Kind::Footprint).unwrap(), true).unwrap();
    let error = footprint.execute(footprint.revision(), Action::EditPins { changes: vec![PinChange::Delete { unit, object: 1 }] }).unwrap_err();
    assert!(error.contains("symbol document"), "{error}");
}

/// An added pin with a number another unit already shows joins that terminal: it takes the
/// terminal's name and type instead of clearing them with its own empty name.
#[test]
fn edit_pins_adds_a_shared_terminal_with_its_existing_name() {
    let mut session = Session::new(Item::new(Kind::Symbol).unwrap(), true).unwrap();
    let first_unit = session.snapshot().unit.clone();
    let (first, pin) = pins(&session.snapshot().objects)["1"].clone();
    let named = renamed(&pin, "IN", ElectricalType::Input);
    session.execute(session.revision(), Action::Replace { object: first, primitive: named }).unwrap();
    session.execute(session.revision(), Action::AddUnit { unit: "unit-b".into() }).unwrap();
    let mut unnamed = renamed(&pin, "", ElectricalType::Passive);
    if let Primitive::Pin { name, .. } = &mut unnamed {
        *name = None;
    }
    let changes = vec![PinChange::Insert { unit: "unit-b".into(), primitive: unnamed }];
    session.execute(session.revision(), Action::EditPins { changes }).unwrap();
    let item = session.snapshot();
    let other = if item.unit == first_unit { &item.other_units["unit-b"] } else { &item.objects };
    let active = if item.unit == first_unit { &item.objects } else { &item.other_units[&first_unit] };
    for objects in [active, other] {
        let Primitive::Pin { name, electrical_type, .. } = &pins(objects)["1"].1 else { panic!("pin expected") };
        assert_eq!((name.as_deref(), *electrical_type), (Some("IN"), ElectricalType::Input));
    }
}

/// A terminal shown in two units keeps one name and type, whichever appearance the table changed,
/// and two appearances that disagree are refused.
#[test]
fn edit_pins_keeps_a_shared_terminal_consistent_across_units() {
    let mut session = Session::new(Item::new(Kind::Symbol).unwrap(), true).unwrap();
    let first_unit = session.snapshot().unit.clone();
    let (_, pin) = pins(&session.snapshot().objects)["1"].clone();
    session.execute(session.revision(), Action::AddUnit { unit: "unit-b".into() }).unwrap();
    session.execute(session.revision(), Action::Insert { primitive: pin.clone() }).unwrap();
    session.execute(session.revision(), Action::SelectUnit { unit: first_unit.clone() }).unwrap();
    let inactive = pins(&session.snapshot().other_units["unit-b"]);
    let (shared, shown) = inactive["1"].clone();
    let changes = vec![PinChange::Replace { unit: "unit-b".into(), object: shared, primitive: renamed(&shown, "VCC", ElectricalType::PowerIn) }];
    session.execute(session.revision(), Action::EditPins { changes }).unwrap();
    let item = session.snapshot();
    for objects in [&item.objects, &item.other_units["unit-b"]] {
        let Primitive::Pin { name, electrical_type, .. } = &pins(objects)["1"].1 else { panic!("pin expected") };
        assert_eq!((name.as_deref(), *electrical_type), (Some("VCC"), ElectricalType::PowerIn));
    }
    let (active, primitive) = pins(&item.objects)["1"].clone();
    let conflict = vec![
        PinChange::Replace { unit: first_unit, object: active, primitive: renamed(&primitive, "A", ElectricalType::Input) },
        PinChange::Replace { unit: "unit-b".into(), object: shared, primitive: renamed(&shown, "B", ElectricalType::Input) },
    ];
    let error = session.execute(session.revision(), Action::EditPins { changes: conflict }).unwrap_err();
    assert!(error.contains("same name and type"), "{error}");
}

/// Renaming a shared terminal in one unit while only moving its appearance in another unit is one
/// edit, not a conflict: the moved appearance takes the new name and keeps its new position.
#[test]
fn edit_pins_renames_a_shared_terminal_while_another_unit_moves_it() {
    let mut session = Session::new(Item::new(Kind::Symbol).unwrap(), true).unwrap();
    let first_unit = session.snapshot().unit.clone();
    let (_, pin) = pins(&session.snapshot().objects)["1"].clone();
    session.execute(session.revision(), Action::AddUnit { unit: "unit-b".into() }).unwrap();
    session.execute(session.revision(), Action::Insert { primitive: pin.clone() }).unwrap();
    session.execute(session.revision(), Action::SelectUnit { unit: first_unit.clone() }).unwrap();
    let item = session.snapshot();
    let (active, shown) = pins(&item.objects)["1"].clone();
    let (moved, other) = pins(&item.other_units["unit-b"])["1"].clone();
    let changes = vec![
        PinChange::Replace { unit: first_unit, object: active, primitive: renamed(&shown, "CLK", ElectricalType::Input) },
        PinChange::Replace { unit: "unit-b".into(), object: moved, primitive: numbered(&other, "1", 5_080_000) },
    ];
    session.execute(session.revision(), Action::EditPins { changes }).unwrap();
    let item = session.snapshot();
    for objects in [&item.objects, &item.other_units["unit-b"]] {
        let Primitive::Pin { name, electrical_type, .. } = &pins(objects)["1"].1 else { panic!("pin expected") };
        assert_eq!((name.as_deref(), *electrical_type), (Some("CLK"), ElectricalType::Input));
    }
    let Primitive::Pin { at, .. } = &pins(&item.other_units["unit-b"])["1"].1 else { panic!("pin expected") };
    assert_eq!(at.y_nm, 5_080_000, "the geometry-only edit still applies");
}

/// The batch bound follows the per-unit drawing limit: a multi-unit edit may change more pins in
/// total than one drawing holds. Per-unit pin counts and positions stay with document validation,
/// so this checks only the batch bound of [`apply`].
#[test]
fn edit_pins_accepts_a_batch_larger_than_one_drawing_across_units() {
    let mut session = Session::new(Item::new(Kind::Symbol).unwrap(), true).unwrap();
    let first_unit = session.snapshot().unit.clone();
    let (_, pin) = pins(&session.snapshot().objects)["1"].clone();
    session.execute(session.revision(), Action::AddUnit { unit: "unit-b".into() }).unwrap();
    let mut item = (*session.snapshot()).clone();
    let limit = item.max_objects();
    let insert = |index: usize| {
        let unit = if index.is_multiple_of(2) { first_unit.clone() } else { "unit-b".to_string() };
        PinChange::Insert { unit, primitive: numbered(&pin, &format!("N{index}"), 0) }
    };
    let mut cursor = item.allocation.object + 1;
    apply(&mut item, (0..=limit).map(insert).collect(), &mut cursor).unwrap();
    let mut item = (*session.snapshot()).clone();
    let error = apply(&mut item, (0..=limit * 4).map(insert).collect(), &mut cursor).unwrap_err();
    assert!(error.contains("drawing limit"), "{error}");
}

/// Copy a pin with another differential-pair polarity, keeping its number and geometry.
fn polarized(primitive: &Primitive, polarity: Option<crate::schematic::DifferentialPolarity>) -> Primitive {
    let mut primitive = primitive.clone();
    if let Primitive::Pin { differential_polarity, .. } = &mut primitive {
        *differential_polarity = polarity;
    }
    primitive
}

/// Inserting a new unit appearance of a polarity-marked terminal inherits its polarity in both
/// inactive and active units; replacing polarity on any unit propagates across units; conflicting
/// polarity replacements on the same terminal are rejected.
#[test]
fn edit_pins_preserves_and_propagates_differential_polarity_across_units() {
    use crate::schematic::DifferentialPolarity;

    let mut session = Session::new(Item::new(Kind::Symbol).unwrap(), true).unwrap();
    let unit_a = session.snapshot().unit.clone();
    let (pin1_id, pin1) = pins(&session.snapshot().objects)["1"].clone();
    let marked = polarized(&renamed(&pin1, "D+", ElectricalType::Bidirectional), Some(DifferentialPolarity::Positive));
    session.execute(session.revision(), Action::Replace { object: pin1_id, primitive: marked }).unwrap();
    session.execute(session.revision(), Action::AddUnit { unit: "unit-b".into() }).unwrap();
    session.execute(session.revision(), Action::AddUnit { unit: "unit-c".into() }).unwrap();

    // Insert an unmarked appearance of terminal 1 into inactive unit-b while unit-c is active:
    // it must inherit Positive from unit_a instead of failing validation or wiping polarity.
    let unmarked = polarized(&pin1, None);
    let insert_b = vec![PinChange::Insert { unit: "unit-b".into(), primitive: unmarked.clone() }];
    session.execute(session.revision(), Action::EditPins { changes: insert_b }).unwrap();
    // Insert another unmarked appearance of terminal 1 into the active unit (unit-c):
    // it must also inherit Positive instead of overwriting other units with None.
    let insert_c = vec![PinChange::Insert { unit: "unit-c".into(), primitive: unmarked }];
    session.execute(session.revision(), Action::EditPins { changes: insert_c }).unwrap();

    let item = session.snapshot();
    for objects in [&item.objects, &item.other_units[&unit_a], &item.other_units["unit-b"]] {
        let Primitive::Pin { name, differential_polarity, .. } = &pins(objects)["1"].1 else { panic!("pin expected") };
        assert_eq!((name.as_deref(), *differential_polarity), (Some("D+"), Some(DifferentialPolarity::Positive)));
    }

    // Replacing polarity on an inactive unit propagates to the active unit and all other units.
    let (inactive_id, inactive_pin) = pins(&item.other_units["unit-b"])["1"].clone();
    session
        .execute(
            session.revision(),
            Action::EditPins {
                changes: vec![PinChange::Replace {
                    unit: "unit-b".into(),
                    object: inactive_id,
                    primitive: polarized(&inactive_pin, Some(DifferentialPolarity::Negative)),
                }],
            },
        )
        .unwrap();
    let item = session.snapshot();
    for objects in [&item.objects, &item.other_units[&unit_a], &item.other_units["unit-b"]] {
        let Primitive::Pin { differential_polarity, .. } = &pins(objects)["1"].1 else { panic!("pin expected") };
        assert_eq!(*differential_polarity, Some(DifferentialPolarity::Negative));
    }

    // Conflicting polarity edits on two appearances of the same terminal in one batch are rejected.
    let (active_id, active_pin) = pins(&item.objects)["1"].clone();
    let (inactive_id, inactive_pin) = pins(&item.other_units["unit-b"])["1"].clone();
    let conflict = vec![
        PinChange::Replace { unit: "unit-c".into(), object: active_id, primitive: polarized(&active_pin, Some(DifferentialPolarity::Positive)) },
        PinChange::Replace { unit: "unit-b".into(), object: inactive_id, primitive: polarized(&inactive_pin, None) },
    ];
    let error = session.execute(session.revision(), Action::EditPins { changes: conflict }).unwrap_err();
    assert!(error.contains("same name and type"), "{error}");
}
