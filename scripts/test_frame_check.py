"""Use the PPM format from compositor/src/backend/debug_frames.rs."""

import tempfile
import unittest
from pathlib import Path

from frame_check import compare_frames


class FrameCheck(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.pair(1, b"rgbrgb")
        self.pair(3, b"bgrrgb")
        self.trace = (
            "debug diff frame=1 age=0 count=0 damage=[(0, 0, 2, 1)]\n"
            "debug diff frame=3 age=2 count=0 damage=[(0, 0, 1, 1)]\n"
        )

    def check(self):
        return compare_frames(self.root, self.trace, last_step=3, minimum_partial=1)

    def pair(self, step, pixels):
        for kind in ("inc", "ref"):
            path = self.root / f"f{step:05}.{kind}.ppm"
            path.write_bytes(b"P6\n2 1\n255\n" + pixels)

    def test_only_steps_with_damage_need_a_pair(self):
        self.assertEqual(self.check(), (2, 1))

    def test_an_unreported_frame_fails(self):
        self.pair(2, b"rgbrgb")
        with self.assertRaisesRegex(RuntimeError, "No render trace for f00002"):
            self.check()

    def test_an_entire_missing_pair_fails(self):
        self.trace += "debug diff frame=2 age=2 count=0 damage=[(0, 0, 1, 1)]\n"
        with self.assertRaisesRegex(RuntimeError, "f00002"):
            self.check()

    def test_partial_repaints_need_a_reused_buffer_and_a_smaller_area(self):
        original = self.trace
        for trace in (
            original.replace("age=2", "age=0"),
            original.replace("(0, 0, 1, 1)", "(0, 0, 1, 1), (1, 0, 1, 1)"),
            original.replace("[(0, 0, 1, 1)]", "[]"),
        ):
            with self.subTest(trace=trace):
                self.trace = trace
                with self.assertRaisesRegex(RuntimeError, "partial repaint"):
                    self.check()

    def test_missing_frame_fails_on_either_side(self):
        self.trace += "debug diff frame=2 age=2 count=0 damage=[(0, 0, 1, 1)]\n"
        for kind in ("inc", "ref"):
            with self.subTest(kind=kind):
                self.pair(2, b"rgbrgb")
                (self.root / f"f00002.{kind}.ppm").unlink()
                with self.assertRaisesRegex(RuntimeError, "f00002"):
                    self.check()

    def test_two_equal_partial_writes_fail(self):
        self.pair(3, b"rgb")
        with self.assertRaisesRegex(RuntimeError, "Incomplete RGB frame at f00003"):
            self.check()

    def test_motion_is_required(self):
        self.pair(3, b"rgbrgb")
        with self.assertRaisesRegex(RuntimeError, "No visible change"):
            self.check()

    def test_different_pixels_fail(self):
        (self.root / "f00003.ref.ppm").write_bytes(b"P6\n2 1\n255\nrgbrgb")
        with self.assertRaisesRegex(RuntimeError, "f00003"):
            self.check()
