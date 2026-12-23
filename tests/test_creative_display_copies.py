"""The creative parity comparison must fail if display copies are absent."""

import contextlib
import io
import unittest

from tools.test_creative_parity import compare_display_copies


class CreativeDisplayCopiesTests(unittest.TestCase):
    def test_missing_display_copies_are_not_a_pass(self):
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertNotEqual(compare_display_copies([], []), 0)
