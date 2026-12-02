"""Exercise class binding operands against the published command parameters."""

import json
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator

CONTRACTS = Path(__file__).resolve().parent.parent / "docs/schemas/command-contracts.json"


class ImpedanceBindingSchemaTests(unittest.TestCase):
    def test_class_ids_have_one_spelling_in_both_profile_modes(self):
        contracts = json.loads(CONTRACTS.read_text(encoding="utf-8"))
        validator = Draft202012Validator(contracts["commands"]["pcb.set_impedance_profiles"]["params"])
        uid = "deadbeef-0000-4000-8000-000000000001"
        for mode in ("single_ended", "differential"):
            profile = {"id": uid.upper(), "name": "USB", "layers": [],
                       "target": {"mode": mode, "nominal_milliohm": 50000, "tolerance_milliohm": 0}}
            for classes, valid in (([uid], True), ([uid, uid], False), ([uid.upper()], False),
                                   ([uid, uid.upper()], False), ([uid + "\n"], False), ([], False)):
                with self.subTest(mode=mode, classes=classes):
                    params = {"board": uid, "expected_revision": 2, "profiles": [{**profile, "classes": classes}]}
                    self.assertEqual(validator.is_valid(params), valid)


if __name__ == "__main__":
    unittest.main()
