"""Check the published clip selection contract with the same spellings used by command tests."""

import json
import unittest
from pathlib import Path
from uuid import UUID

from jsonschema import Draft202012Validator


class ClipTrackSchemaTests(unittest.TestCase):
    def test_selection(self):
        contracts = Path(__file__).resolve().parents[1] / "docs/schemas/command-contracts.json"
        params = json.loads(contracts.read_text(encoding="utf-8"))["commands"]["pcb.clip_dangling_tracks"]["params"]
        validate = Draft202012Validator(params, format_checker=Draft202012Validator.FORMAT_CHECKER).is_valid
        track = UUID(int=0xabcd)
        text = str(track)
        request = {"board": text, "expected_revision": 0}
        full = [str(UUID(int=i + 1)) for i in range(2048)]
        for selection in ([text], full):
            self.assertTrue(validate({**request, "tracks": selection}))
        for selection in ([], [str(UUID(int=0))], [text, text], [text, text.upper()], [text.upper()],
                          [track.hex], ["{" + text + "}"], [track.urn], [text + "\n"], full + [text]):
            with self.subTest(selection=selection[:2], size=len(selection)):
                self.assertFalse(validate({**request, "tracks": selection}))


if __name__ == "__main__":
    unittest.main()
