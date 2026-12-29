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
        self.pair(1, b"rgb")
        self.pair(3, b"bgr")

    def pair(self, step, pixels):
        for kind in ("inc", "ref"):
            path = self.root / f"f{step:05}.{kind}.ppm"
            path.write_bytes(b"P6\n1 1\n255\n" + pixels)

    def test_only_steps_with_damage_need_a_pair(self):
        self.assertEqual(compare_frames(self.root), 2)

    def test_missing_frame_fails_on_either_side(self):
        for kind in ("inc", "ref"):
            with self.subTest(kind=kind):
                self.pair(2, b"rgb")
                (self.root / f"f00002.{kind}.ppm").unlink()
                with self.assertRaisesRegex(RuntimeError, "f00002"):
                    compare_frames(self.root)

    def test_two_equal_partial_writes_fail(self):
        self.pair(2, b"rg")
        with self.assertRaisesRegex(RuntimeError, "f00002"):
            compare_frames(self.root)

    def test_motion_is_required(self):
        self.pair(3, b"rgb")
        with self.assertRaisesRegex(RuntimeError, "No visible change"):
            compare_frames(self.root)

    def test_different_pixels_fail(self):
        (self.root / "f00003.ref.ppm").write_bytes(b"P6\n1 1\n255\nrgb")
        with self.assertRaisesRegex(RuntimeError, "f00003"):
            compare_frames(self.root)
