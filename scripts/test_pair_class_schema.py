"""Check the published command contracts against the numeric cases exercised by the engine."""

import json
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator


MAX_U64 = (1 << 64) - 1


class PairClassSchemaTests(unittest.TestCase):
    def setUp(self):
        path = Path(__file__).resolve().parents[1] / 'docs/schemas/command-contracts.json'
        self.commands = json.loads(path.read_text(encoding='utf-8'))['commands']
        self.uid = '01234567-89ab-4cde-8fab-0123456789ab'

    def test_set_and_resolve_dimensions(self):
        uid = self.uid
        for gap, valid in [(1, True), (1.0, True), (1.25, False), (None, False)]:
            row = {'gap_nm': gap}
            edit = {'class': uid, 'name': 'Lane', 'priority': 0, 'pairs': [uid],
                    'expected_revision': 1, 'layers': {uid: row}}
            query = {'pair': uid, 'expected_revision': 1, 'pair_override': row}
            for command, args in [('pair_classes.set', edit),
                                  ('pair_classes.set', dict(edit, dry_run=True)),
                                  ('pair_classes.resolve', query)]:
                with self.subTest(command=command, gap=gap, preview=args.get('dry_run')):
                    self.assertEqual(Draft202012Validator(self.commands[command]['params']).is_valid(args), valid)

    def test_revision_bounds_across_pair_class_commands(self):
        uid = self.uid
        # JSON Schema Draft 2020-12 checks mathematical integer bounds (0..=2^64-1); runtime
        # additionally enforces unsigned 64-bit JSON integer tokens (rejecting 1.0 / 1e0).
        for value, valid in [
            (0, True),
            (1, True),
            (MAX_U64, True),
            (MAX_U64 + 1, False),
            (-1, False),
            (1.5, False),
            (None, False),
            ('1', False),
            (True, False),
        ]:
            cases = [
                ('pair_classes.set', {'class': uid, 'name': 'Lane', 'priority': 0, 'pairs': [uid], 'expected_revision': value}),
                ('pair_classes.set', {'class': uid, 'name': 'Lane', 'priority': 0, 'pairs': [uid], 'expected_revision': value, 'dry_run': True}),
                ('pair_classes.remove', {'class': uid, 'expected_revision': value}),
                ('pair_classes.remove', {'class': uid, 'expected_revision': value, 'dry_run': True}),
                ('pair_classes.resolve', {'pair': uid, 'expected_revision': value}),
                ('pair_classes.resolve', {'pair': uid, 'expected_revision': 1, 'result_revision': value}),
            ]
            for command, args in cases:
                with self.subTest(command=command, value=value, preview=args.get('dry_run'), result_rev='result_revision' in args):
                    self.assertEqual(Draft202012Validator(self.commands[command]['params']).is_valid(args), valid)


if __name__ == '__main__':
    unittest.main()
