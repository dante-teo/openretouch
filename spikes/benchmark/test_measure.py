"""Checks for the pixel diagnostics used by the real-photo cases."""

import unittest

import numpy as np

from measure import boundary_jump, spatial_masks


class DiagnosticTests(unittest.TestCase):
    def test_brush_support_covers_its_half_pixel_sampling_fringe(self):
        _, support = spatial_masks(
            [0, 0, 20, 20], [{"path": [{"x": 10, "y": 10}], "brush": {"radius": 8}}]
        )
        self.assertEqual(np.count_nonzero(support), 216)
        self.assertTrue(support[13, 17])
        self.assertFalse(support[12, 18])

    def test_boundary_jump_measures_only_the_new_step_across_the_mask(self):
        source = np.tile(np.arange(6) / 16, (6, 1))
        inside = np.zeros((6, 6), bool)
        inside[2:4, 2:4] = True
        self.assertEqual(boundary_jump(source, source, inside), 0)
        self.assertEqual(boundary_jump(source, source + .125, inside), 0)
        self.assertEqual(boundary_jump(source, source + .125 * inside, inside), .125)


if __name__ == "__main__":
    unittest.main()
