"""Required Picture frame native boundary/parity tests (no rhino3dm or bpy required)."""
import importlib.util
import math
import os
from pathlib import Path
import sys
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]


def _load_picture():
    pkg = types.ModuleType("narwhal3d")
    pkg.__path__ = [str(ROOT / "narwhal3d")]
    sys.modules["narwhal3d"] = pkg
    spec = importlib.util.spec_from_file_location("narwhal3d.picture", ROOT / "narwhal3d" / "picture.py")
    mod = importlib.util.module_from_spec(spec)
    sys.modules["narwhal3d.picture"] = mod
    spec.loader.exec_module(mod)
    return mod


picture = _load_picture()


class PictureFrameNativeTests(unittest.TestCase):
    def setUp(self):
        self.before = picture._NATIVE_CALLS

    def test_axis_aligned_sheared_and_reversed_corners_and_uv(self):
        f = picture.make_frame("img.png", (1, 2, 3), (10, 0, 0), (4, 5, 0))
        self.assertEqual(
            picture.corners(f),
            [(1.0, 2.0, 3.0), (11.0, 2.0, 3.0), (15.0, 7.0, 3.0), (5.0, 7.0, 3.0)],
        )
        u, v = picture.uv_of(f, (6.5, 5.75, 3.0))
        self.assertAlmostEqual(u, 0.25, places=14)
        self.assertAlmostEqual(v, 0.75, places=14)

        rev = picture.make_frame("rev.png", (8, 4, 0), (-8, 0, 0), (0, -4, 0))
        self.assertEqual(
            picture.corners(rev),
            [(8.0, 4.0, 0.0), (0.0, 4.0, 0.0), (0.0, 0.0, 0.0), (8.0, 0.0, 0.0)],
        )
        self.assertEqual(picture.uv_of(rev, (6, 3, 0)), (0.25, 0.25))
        self.assertEqual(picture.uv_of(rev, (10, 5, 0)), (-0.25, -0.25))
        self.assertGreater(picture._NATIVE_CALLS, self.before)

    def test_singular_frames_and_transform_frame(self):
        for u, v in (
            ((0, 0, 0), (0, 5, 0)),
            ((2, 4, -2), (6, 12, -6)),
            ((3, -1, 2), (-6, 2, -4)),
        ):
            self.assertEqual(
                picture.uv_of(picture.make_frame("s.png", (1, 2, 3), u, v), (4, 5, 6)),
                (0.0, 0.0),
            )

        f = {"image": "a.png", "origin": [1.0, 2.0, 3.0], "u": [10.0, 0.0, 0.0],
             "v": [0.0, 5.0, 0.0], "extra": 42}
        rot_trans = [
            [0.0, -1.0, 0.0, 5.0],
            [1.0, 0.0, 0.0, -2.0],
            [0.0, 0.0, 1.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
        moved = picture.transform_frame(f, rot_trans)
        self.assertEqual(moved["image"], "a.png")
        self.assertEqual(moved["extra"], 42)
        self.assertEqual(moved["origin"], [3.0, -1.0, 4.0])
        self.assertEqual(moved["u"], [0.0, 10.0, 0.0])
        self.assertEqual(moved["v"], [-5.0, 0.0, 0.0])
        self.assertEqual(f["origin"], [1.0, 2.0, 3.0])

    def test_fit_size_and_refusals(self):
        self.assertEqual(picture.fit_size(2.0, 4.0, 7.0), (14.0, 7.0, 1.0, 1.0))
        self.assertEqual(picture.fit_size(2.0, -6.0, -2.0), (6.0, 3.0, -1.0, -1.0))
        self.assertEqual(picture.fit_size(2.0, -0.0, 0.0), (0.0, 0.0, 1.0, 1.0))

        base = picture.make_frame("b.png", (0, 0, 0), (1, 0, 0), (0, 1, 0))
        for bad in (float("nan"), float("inf"), float("-inf")):
            with self.assertRaises(ValueError):
                picture.corners(picture.make_frame("b.png", (bad, 0, 0), (1, 0, 0), (0, 1, 0)))
            with self.assertRaises(ValueError):
                picture.uv_of(base, (bad, 0, 0))
            with self.assertRaises(ValueError):
                picture.transform_frame(base, [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0], [0, 0, 0, bad]])
            with self.assertRaises(ValueError):
                picture.fit_size(bad, 1.0, 1.0)
            with self.assertRaises(ValueError):
                picture.fit_size(2.0, bad, 1.0)
        for bad_aspect in (0.0, -0.0, -2.0):
            with self.assertRaises(ValueError):
                picture.fit_size(bad_aspect, 1.0, 1.0)

    def test_fail_closed_when_native_library_missing_or_empty(self):
        saved_env = os.environ.get("NARWHAL_PURE_CORE")
        saved_cache = picture._BINDING_CACHE
        try:
            for bad in ("", str(ROOT / "nonexistent_pure_core.dll")):
                os.environ["NARWHAL_PURE_CORE"] = bad
                picture._BINDING_CACHE = None
                with self.assertRaises(picture.NativePictureError):
                    picture.fit_size(2.0, 4.0, 7.0)
        finally:
            if saved_env is None:
                os.environ.pop("NARWHAL_PURE_CORE", None)
            else:
                os.environ["NARWHAL_PURE_CORE"] = saved_env
            picture._BINDING_CACHE = saved_cache


if __name__ == "__main__":
    unittest.main(verbosity=2)
