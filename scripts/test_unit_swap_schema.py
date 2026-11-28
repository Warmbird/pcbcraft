"""Validate occupied-slot addresses in the published schematic.swap_units contract."""

import json
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator

CONTRACTS = Path(__file__).resolve().parent.parent / "docs/schemas/command-contracts.json"


class UnitSwapSchemaTests(unittest.TestCase):
    def test_both_slots_require_native_addresses(self):
        contracts = json.loads(CONTRACTS.read_text(encoding="utf-8"))
        validate = Draft202012Validator(contracts["commands"]["schematic.swap_units"]["params"]).is_valid
        for side in ("a", "b"):
            request = {"a": {"part_instance": "component-1", "unit": "a"},
                       "b": {"part_instance": "component-2", "unit": "b"}, "expected_revision": 1}
            for suffix, valid in (("1", True), ("0", False), ("01", False), ("1\n", False),
                                  ("999999999999999999", True), ("9000000000000000000", True),
                                  ("9223372036854775806", True), ("9223372036854775807", True),
                                  ("9223372036854775808", False), ("18446744073709551616", False)):
                with self.subTest(side=side, suffix=suffix):
                    request[side]["part_instance"] = "component-" + suffix
                    self.assertEqual(validate(request), valid)
            request[side] = {"part_instance": "component-1", "unit": "a\n"}
            self.assertFalse(validate(request))


if __name__ == "__main__":
    unittest.main()
