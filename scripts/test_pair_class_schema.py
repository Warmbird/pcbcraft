"""Check the published command contracts against the numeric cases exercised by the engine."""

import json
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator


class PairClassSchemaTests(unittest.TestCase):
    def test_set_and_resolve_dimensions(self):
        path = Path(__file__).resolve().parents[1] / 'docs/schemas/command-contracts.json'
        commands = json.loads(path.read_text(encoding='utf-8'))['commands']
        uid = '01234567-89ab-4cde-8fab-0123456789ab'
        for gap, valid in [(1, True), (1.0, True), (1.25, False), (None, False)]:
            row = {'gap_nm': gap}
            edit = {'class': uid, 'name': 'Lane', 'priority': 0, 'pairs': [uid],
                    'expected_revision': 1, 'layers': {uid: row}}
            query = {'pair': uid, 'expected_revision': 1, 'pair_override': row}
            for command, args in [('pair_classes.set', edit),
                                  ('pair_classes.set', dict(edit, dry_run=True)),
                                  ('pair_classes.resolve', query)]:
                with self.subTest(command=command, gap=gap, preview=args.get('dry_run')):
                    self.assertEqual(Draft202012Validator(commands[command]['params']).is_valid(args), valid)


if __name__ == '__main__':
    unittest.main()
