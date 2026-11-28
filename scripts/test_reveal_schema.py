"""Check the published reveal schema against the same cases as live dispatch."""

import json
from pathlib import Path
import unittest

from jsonschema import Draft202012Validator


ROOT = Path(__file__).resolve().parents[1]
COMMAND = "view.reveal_schematic_object"


class RevealSchemaTests(unittest.TestCase):
    def test_reveal_addresses_match_live_cases(self):
        snapshot = json.loads((ROOT / "docs/schemas/command-contracts.json").read_text(encoding="utf-8"))
        schema = snapshot["window_commands"][COMMAND]["params"]
        Draft202012Validator.check_schema(schema)
        validator = Draft202012Validator(schema)
        cases = json.loads((ROOT / "crates/app/src/tests/fixtures/reveal-addresses.json").read_text(encoding="utf-8"))
        params = {"view": "1", "expected_revision": "1", "uuid": "00000000-0000-0000-0000-000000000000"}
        for field in ("view", "expected_revision"):
            for value, accepted in cases:
                with self.subTest(field=field, value=value):
                    self.assertEqual(validator.is_valid({**params, field: value}), accepted)


if __name__ == "__main__":
    unittest.main()
