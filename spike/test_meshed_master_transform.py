"""Non-uniform transforms of exact masters: the host side.

Run with bundled Python (no Blender window or native rebuild):
    PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=vendor/occt \
      tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 -B \
      spike/test_meshed_master_transform.py

MEASURED: a Gumball-extruded circle, unlike a primitive cylinder, exposes invalid
edge polygons after GTransform of a master meshed in place. That hazard and its negative
control are native now (geometry_core meshed_master_transform_tests, which meshes the
same producer's recipe at the display deflection). This keeps the host side: the real
producers, recipe update, honesty, an untouched source master and a .3dm round trip.
"""
import json
import math
import os
import sys
import types
import unittest

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg

from narwhal3d import bridge, kernel
from narwhal3d.kernel import occt_backend as occt


CASES = (
    ("X", (2.0, 1.0, 1.0), 0.0),
    ("Y", (1.0, 2.0, 1.0), 0.0),
    ("Z", (1.0, 1.0, 2.0), 0.0),
    ("mirrored_X", (-2.0, 1.0, 1.0), 0.0),
    ("shear_XY", (1.0, 1.0, 1.0), 0.5),
    ("uniform", (2.0, 2.0, 2.0), 0.0),
    ("mirror_similarity", (-1.0, 1.0, 1.0), 0.0),
)


def make_source(region=False):
    circle = bridge.make_circle((0.0, 0.0, 0.0), 3.0)
    if region:
        face = bridge.make_planar_srf([circle])[0]
        return bridge.make_extrude_srf(face, 5.0, direction=(0.0, 0.0, 1.0))
    return bridge.gumball_extrude(circle, (0.0, 0.0, 1.0), 5.0)


def xform_for(scales, shear):
    xform = r3.Transform.Scale(r3.Plane.WorldXY(), *scales)
    xform.M01 = shear
    return xform


class MeshedMasterTransformTests(unittest.TestCase):
    def assert_shape(self, shape, scales, shear):
        self.assertTrue(occt.is_valid(shape))
        self.assertTrue(occt.is_airtight(shape))
        self.assertEqual(occt.solid_count(shape), 1)
        self.assertEqual(occt.face_count(shape), 3)
        self.assertEqual(occt.face_types(shape).get("PLANE"), 2)
        sx, sy, sz = scales
        radius_x = 3.0 * math.hypot(sx, shear)
        radius_y = 3.0 * abs(sy)
        expected = ((-radius_x, -radius_y, 0.0),
                    (radius_x, radius_y, 5.0 * sz))
        for actual_row, expected_row in zip(occt.tight_bbox(shape), expected):
            for actual, want in zip(actual_row, expected_row):
                self.assertAlmostEqual(actual, want, delta=1e-6)
        volume = math.pi * 9.0 * 5.0 * abs(sx * sy * sz)
        self.assertAlmostEqual(occt.volume(shape), volume, delta=volume * 1e-8)
        sides = [f for f in occt.unique_faces(shape) if occt.face_plane(f) is None]
        self.assertEqual(len(sides), 1)
        # Exact surface points (native samples of the face's own surface, not a
        # tessellation). These samples VERIFY its equation; no sampled shape is built.
        fractions = [i / 24 for i in range(25)], [j / 4 for j in range(5)]
        samples = occt.face_normal_samples(sides[0], *fractions)[0]
        self.assertEqual(len(samples), 125)
        for (px, py, pz), _normal in samples:
            y = py / sy
            x = (px - shear * y) / sx
            self.assertAlmostEqual((x * x + y * y) / 9.0, 1.0, delta=1e-9)
            self.assertGreaterEqual(pz / sz, -1e-7)
            self.assertLessEqual(pz / sz, 5.0 + 1e-7)

    def test_native_meshers_leave_the_master_unmeshed(self):
        master = kernel.master_of(make_source())
        before = occt.shape_to_bytes(master, triangles=True)
        verts, tris, edges = occt.tessellate_with_edges(master)
        self.assertTrue(verts and tris and edges)
        parts = occt.subobject_topology(master)
        self.assertTrue(parts["faces"] and parts["edges"] and parts["vertices"])
        self.assertEqual(occt.shape_to_bytes(master, triangles=True), before)

    def test_meshed_master_transforms_and_roundtrips(self):
        for region in (False, True):
            for label, scales, shear in CASES:
                    with self.subTest(region=region, case=label):
                        original = make_source(region)
                        master = kernel.master_of(original)
                        recipe = kernel.recipe_of(original)
                        original_bytes = occt.shape_to_bytes(master, triangles=True)
                        original_strings = dict(original.GetUserStrings())
                        duplicate = original.Duplicate()
                        self.assertTrue(kernel.master_of(duplicate) is master)
                        xform = xform_for(scales, shear)
                        matrix = bridge._xform_matrix(xform)
                        if not occt.is_similarity(matrix):
                            raw = occt.transform(master, matrix, recognise=False)
                            self.assertTrue(occt.is_airtight(raw),
                                            "GTransform failed before face recognition")
                        result = bridge.transform_geometry(duplicate, xform)
                        transformed = kernel.master_of(result)
                        self.assertIsNotNone(transformed)
                        self.assertIsNot(transformed, master)
                        self.assert_shape(transformed, scales, shear)
                        self.assertIsNone(kernel.honesty_problem(result))
                        updated = kernel.recipe_of(result)
                        self.assertEqual(updated["kind"], "prism" if region else "extrusion")
                        self.assert_shape(occt.from_recipe(json.loads(json.dumps(updated))),
                                          scales, shear)

                        # Actual .3dm serialization in memory, with the registry empty:
                        # a surviving process-local key must not make reload appear sound.
                        doc = r3.File3dm()
                        doc.Objects.AddBrep(result, r3.ObjectAttributes())
                        encoded = doc.Encode()
                        registry = kernel.master_registry_snapshot()
                        try:
                            kernel.forget_masters()
                            restored = list(r3.File3dm.Decode(encoded).Objects)[0].Geometry
                            self.assertIsNone(kernel.master_of(restored))
                            self.assertTrue(bridge.rehydrate_master(restored))
                            self.assert_shape(kernel.master_of(restored), scales, shear)
                        finally:
                            kernel.restore_master_registry(registry)

                        self.assertTrue(kernel.master_of(original) is master)
                        self.assertEqual(dict(original.GetUserStrings()), original_strings)
                        self.assertEqual(kernel.recipe_of(original), recipe)
                        self.assert_shape(master, (1.0, 1.0, 1.0), 0.0)
                        self.assertEqual(occt.shape_to_bytes(master, triangles=True),
                                         original_bytes)


if __name__ == "__main__":
    unittest.main(verbosity=2)
