#!/usr/bin/env python3
"""Native recipe replay (#234 A1) reproduces the retired Python from_recipe byte for byte.

`spike/data/native_recipe_goldens.json` freezes the SHA-256 of the Python engine's exact
BinTools output for 107 trees (generated before it was removed). Production `from_recipe`
is now native: direct native replay must match the goldens exactly, and production must equal
those bytes after the one BinTools read that hands them to Python.

Every case replays one persisted recipe tree twice -- through the Rust/C++ native replay
and through narwhal3d.kernel.occt_backend.from_recipe -- and requires the exact OCCT
BinTools bytes (no triangulation) to be IDENTICAL. Both link the same OCCT 8.0.1, so any
difference in construction order, parameters, unification or transform handling shows up.
Kinds native replay does not carry yet must be refused by name, never approximated.
Requires NARWHAL_GEOMETRY_CORE and the OCP kernel; run by ./run_tests.sh.
"""
from __future__ import annotations

import base64
import json
import math
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from narwhal3d import native_geometry  # noqa: E402
from narwhal3d.kernel import occt_backend as K  # noqa: E402


def rot_z(deg, t=(0.0, 0.0, 0.0), s=1.0):
    c, n = math.cos(math.radians(deg)) * s, math.sin(math.radians(deg)) * s
    return [c, -n, 0.0, t[0], n, c, 0.0, t[1], 0.0, 0.0, s, t[2], 0.0, 0.0, 0.0, 1.0]


def scale(x, y, z, t=(0.0, 0.0, 0.0)):
    return [x, 0.0, 0.0, t[0], 0.0, y, 0.0, t[1], 0.0, 0.0, z, t[2], 0.0, 0.0, 0.0, 1.0]


BOX = {"kind": "box", "dx": 40.0, "dy": 30.0, "dz": 10.0}
CYL = {"kind": "cylinder", "radius": 6.0, "height": 25.0, "xform": rot_z(0, (20.0, 15.0, -5.0))}

S2 = math.sqrt(0.5)
NURBS_CIRCLE = {"ctype": "nurbs", "degree": 2,
                "poles": [[5, 0, 0], [5, 5, 0], [0, 5, 0], [-5, 5, 0], [-5, 0, 0], [-5, -5, 0],
                          [0, -5, 0], [5, -5, 0], [5, 0, 0]],
                "weights": [1, S2, 1, S2, 1, S2, 1, S2, 1],
                "knots": [0, 0, 1, 1, 2, 2, 3, 3, 4, 4]}
KINKED_SQUARE = {"ctype": "nurbs", "degree": 1, "extrusion_kinks": 1,
                 "poles": [[0, 0, 0], [6, 0, 0], [6, 4, 0], [0, 4, 0], [0, 0, 0]],
                 "knots": [0, 1, 2, 3, 4]}
CIRCLE = {"ctype": "circle", "center": [0, 0, 0], "normal": [0, 0, 1], "radius": 3.0}
ARC = {"ctype": "arc", "center": [0, 0, 0], "normal": [0, 0, 1], "xaxis": [1, 0, 0],
       "radius": 4.0, "start": 0.0, "end": math.pi / 2}
SLOT = {"ctype": "polycurve", "segments": [
    {"ctype": "line", "a": [0, 0, 0], "b": [10, 0, 0]},
    {"ctype": "arc", "center": [10, 2, 0], "normal": [0, 0, 1], "xaxis": [0, -1, 0],
     "radius": 2.0, "start": 0.0, "end": math.pi},
    {"ctype": "line", "a": [10, 4, 0], "b": [0, 4, 0]},
    {"ctype": "line", "a": [0, 4, 0], "b": [0, 0, 0]}]}
RECT = {"ctype": "polyline", "points": [[2, 0, 0], [4, 0, 0], [4, 0, 3], [2, 0, 3], [2, 0, 0]]}
RECT_XY = {"ctype": "polyline", "points": [[0, 0, 0], [6, 0, 0], [6, 4, 0], [0, 4, 0], [0, 0, 0]]}
FACE_WITH_HOLE = {"kind": "planar_face", "loops": [
    [{"ctype": "polyline", "points": [[-8, -8, 0], [8, -8, 0], [8, 8, 0], [-8, 8, 0], [-8, -8, 0]]}],
    [CIRCLE]]}

CASES = {
    "box": BOX,
    "cylinder": {"kind": "cylinder", "radius": 3.0, "height": 5.0},
    "sphere": {"kind": "sphere", "radius": 4.5, "xform": rot_z(30, (1.0, 2.0, 3.0))},
    "cone": {"kind": "cone", "radius": 3.0, "height": 7.0},
    "torus": {"kind": "torus", "major": 5.0, "minor": 1.25},
    "truncated_cone": {"kind": "truncated_cone", "radius": 4.0, "top": 1.5, "height": 6.0},
    "tube": {"kind": "tube", "outer": 5.0, "inner": 3.5, "height": 8.0, "xform": rot_z(45)},
    "uniform_scale_rotation": {"kind": "cylinder", "radius": 2.0, "height": 3.0,
                               "xform": rot_z(17, (4.0, -2.0, 1.0), s=2.5)},
    "mirror": {"kind": "cone", "radius": 2.0, "height": 3.0, "xform": scale(-1.0, 1.0, 1.0)},
    "nested_rows_xform": {"kind": "box", "dx": 1.0, "dy": 2.0, "dz": 3.0,
                          "xform": [[1, 0, 0, 5], [0, 1, 0, 6], [0, 0, 1, 7], [0, 0, 0, 1]]},
    "nonuniform_box": {"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 4.0, "xform": scale(2.0, 1.0, 1.0)},
    "nonuniform_cylinder": {"kind": "cylinder", "radius": 3.0, "height": 4.0,
                            "xform": scale(2.0, 1.0, 1.0, (1.0, 1.0, 0.0))},
    "nonuniform_mirror": {"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 4.0, "xform": scale(-2.0, 1.0, 1.0)},
    "union": {"kind": "boolean", "op": "UNION", "a": BOX, "b": CYL},
    "difference": {"kind": "boolean", "op": "DIFFERENCE", "a": BOX, "b": CYL},
    "intersection": {"kind": "boolean", "op": "INTERSECTION", "a": BOX,
                     "b": {"kind": "sphere", "radius": 18.0, "xform": rot_z(0, (20.0, 15.0, 5.0))}},
    "sphere_minus_central_slab": {
        "kind": "boolean", "op": "DIFFERENCE", "a": {"kind": "sphere", "radius": 10.0},
        "b": {"kind": "box", "dx": 30.0, "dy": 30.0, "dz": 2.0, "xform": rot_z(0, (-15.0, -15.0, -1.0))}},
    "extrude_circle": {"kind": "extrusion", "profile": CIRCLE, "dir": [0, 0, 5]},
    "extrude_nurbs_circle": {"kind": "extrusion", "profile": NURBS_CIRCLE, "dir": [0, 0, 7]},
    "extrude_kinked_square": {"kind": "extrusion", "profile": KINKED_SQUARE, "dir": [0, 0, 3],
                              "solid": True},
    "extrude_slot_both": {"kind": "extrusion", "profile": SLOT, "dir": [0, 0, 2], "both": True},
    "extrude_open_arc_surface": {"kind": "extrusion", "profile": ARC, "dir": [0, 0, 4],
                                 "solid": False},
    "extrude_closed_surface_only": {"kind": "extrusion", "profile": CIRCLE, "dir": [1, 0, 4],
                                    "solid": 0, "draft": 0},
    "planar_face_with_hole": FACE_WITH_HOLE,
    "prism_face_with_hole_both": {"kind": "prism", "a": FACE_WITH_HOLE, "dir": [0, 0, 3], "both": True},
    "prism_boundary_only": {"kind": "prism", "a": FACE_WITH_HOLE, "dir": [0, 0, -3], "solid": False},
    "revolve_rectangle_full": {"kind": "revolve", "profile": RECT, "origin": [0, 0, 0],
                               "axis": [0, 0, 1], "angle": 360},
    "revolve_arc_partial": {"kind": "revolve", "profile": ARC, "origin": [0, 0, 0],
                            "axis": [1, 0, 0], "angle": -135.0},
    "union_two_extruded_circles": {
        "kind": "boolean", "op": "UNION",
        "a": {"kind": "extrusion", "profile": CIRCLE, "dir": [0, 0, 5]},
        "b": {"kind": "extrusion", "profile": dict(CIRCLE, center=[4, 0, 0]), "dir": [0, 0, 5]}},
    "nested_tree_with_outer_xform": {
        "kind": "boolean", "op": "DIFFERENCE",
        "a": {"kind": "boolean", "op": "UNION", "a": BOX,
              "b": {"kind": "torus", "major": 8.0, "minor": 2.0, "xform": rot_z(0, (20.0, 15.0, 10.0))}},
        "b": {"kind": "tube", "outer": 4.0, "inner": 2.0, "height": 30.0, "xform": rot_z(0, (5.0, 5.0, -10.0))},
        "xform": rot_z(90, (100.0, 0.0, 0.0))},
}


CASE_DIR = ROOT / "spike" / "data" / "native_recipe_cases"


def json_cases():
    """Per-family case files: [{"name", "recipe", "expect"?: {face_types, volume, airtight,
    places}}] or {"refused": [{"name", "recipe", "kind"}]} entries."""
    cases, refusals = {}, []
    for path in sorted(CASE_DIR.glob("*.json")):
        data = json.loads(path.read_text())
        for case in data.get("cases", []):
            key = f"{path.stem}:{case['name']}"
            if key in cases:
                raise AssertionError(f"duplicate case {key}")
            cases[key] = case
        refusals.extend(data.get("refused", []))
    return cases, refusals


def transported(data):
    """Native bytes as production hands them over: read once into an OCP handle."""
    return K.shape_to_bytes(K.shape_from_bytes(data), triangles=False)


def python_bytes(recipe):
    return K.shape_to_bytes(K.from_recipe(json.loads(json.dumps(recipe))), triangles=False)


def native(recipe):
    return native_geometry.replay_recipe(json.dumps(recipe))


GOLDENS = ROOT / "spike" / "data" / "native_recipe_goldens.json"
# Goldens re-frozen for the patched OCCT kernel (feature `patched-occt`) only. MitCad patch
# 3897 (BRepTools mirror copies wires in reverse order) changes the stored wire order of a
# mirrored copy; MEASURED against the official kernel the geometry is identical (volume,
# face kinds, tolerances, validity, vertex and control-point sets; each minus the other is
# empty). See native/geometry_core/occt_patches/README.md.
PATCHED_OCCT_REFROZEN = {79, 89}


def patched_kernel():
    """True only when the loaded geometry core says it links the patched OCCT kernel."""
    import ctypes
    if not native_geometry.available():
        return False
    try:
        probe = native_geometry._binding_cache.library.narwhal_geometry_core_occt_patched
    except AttributeError:
        return False
    probe.argtypes = []
    probe.restype = ctypes.c_uint32
    return int(probe()) == 1


class NativeRecipeReplay(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not native_geometry.recipe_replay_available():
            raise RuntimeError("native recipe replay unavailable: " + native_geometry.backend_status())

    def test_byte_identical_to_python_kernel(self):
        for name, recipe in CASES.items():
            with self.subTest(name):
                expected = python_bytes(recipe)
                result = native(recipe)
                self.assertTrue(result.ok, f"{name}: {result.kind} {result.status} {result.detail}")
                self.assertEqual(transported(result.data), expected, f"{name}: native bytes differ from from_recipe")
                shape = K.shape_from_bytes(result.data)
                self.assertTrue(K.is_valid(shape), name)

    def test_retired_python_goldens(self):
        """Every tree replays to the exact bytes the retired Python from_recipe produced."""
        import hashlib
        data = json.loads(GOLDENS.read_text())
        self.assertGreaterEqual(len(data["goldens"]), 100)
        patched = patched_kernel()
        self.assertEqual({i for i, g in enumerate(data["goldens"]) if "sha256_patched_occt" in g},
                         PATCHED_OCCT_REFROZEN, "patched-kernel goldens must stay exactly the audited set")
        for index, golden in enumerate(data["goldens"]):
            recipe = golden["recipe"]
            with self.subTest(f"{index} {recipe.get('kind')}"):
                direct = native_geometry.replay_recipe(json.dumps(recipe), supervised=golden["supervised"])
                self.assertTrue(direct.ok, direct.detail)
                expected = golden.get("sha256_patched_occt", golden["sha256"]) if patched else golden["sha256"]
                self.assertEqual(hashlib.sha256(direct.data).hexdigest(), expected,
                                 "native replay drifted from the retired Python engine's exact bytes")
                # Production transports those exact bytes into an OCP handle (one BinTools
                # read, which renormalizes directions/signed zeros like any master load).
                produced = K.shape_to_bytes(K.from_recipe(recipe), triangles=False)
                self.assertEqual(produced, transported(direct.data))
                if golden["supervised"]:
                    self.assertTrue(native(recipe).refused, "cap closure must not run unsupervised")

    def test_family_case_files(self):
        cases, refusals = json_cases()
        for key, case in cases.items():
            with self.subTest(key):
                result = native(case["recipe"])
                self.assertTrue(result.ok, f"{key}: {result.kind} {result.status} {result.detail}")
                self.assertEqual(transported(result.data), python_bytes(case["recipe"]), f"{key}: bytes differ")
                shape = K.shape_from_bytes(result.data)
                expect = case.get("expect", {})
                if "face_types" in expect:
                    self.assertEqual(K.face_types(shape), expect["face_types"], key)
                if "volume" in expect:
                    self.assertAlmostEqual(K.volume(shape), expect["volume"],
                                           places=expect.get("places", 8), msg=key)
                if "airtight" in expect:
                    self.assertEqual(K.is_airtight(shape), expect["airtight"], key)
        for entry in refusals:
            with self.subTest(entry["name"]):
                result = native(entry["recipe"])
                self.assertTrue(result.refused, f"{entry['name']}: {result.kind} {result.detail}")
                self.assertIn(f'"{entry["kind"]}"', result.detail)

    def test_composite_kinds(self):
        """Cap (supervised only), exact Join, Sweep1 parallel/Freeform, tapered extrusion."""
        sys.path.insert(0, str(ROOT / "spike"))
        from test_surfacing_probe import fixture
        from narwhal3d import surfacing_backend as sb

        rail, sections, stations = fixture(parallel=True)
        parallel = sb.sweep1_parallel(rail, sections, stations, axis=[0., 0., 1.],
                                      across=[math.sqrt(.5), math.sqrt(.5), 0.]).recipe
        rail, sections, stations = fixture()
        freeform = sb.sweep1_freeform_approx(rail, sections, stations).recipe
        side = {"kind": "extrusion", "profile": CIRCLE, "dir": [0, 0, 5], "solid": False}
        faces = K.unique_faces(K.from_recipe({"kind": "cylinder", "radius": 2.0, "height": 3.0}))
        packed = K.join_pack(faces)
        joined, groups = native_geometry.join_exact(packed, 0.02)
        self.assertTrue(joined.ok and len(groups) == 1, joined.detail)
        join = {"kind": "join_exact", "version": 1, "tolerance": 0.02,
                "operands": [K.native_master_recipe(f) for f in faces],
                "result": K.native_master_recipe(K.join_unpack(joined.data)[0])}
        from narwhal3d import cap_worker
        box_sides = {"kind": "extrusion", "profile": RECT_XY, "dir": [0, 0, 3], "solid": False}
        versioned_cap = cap_worker.submit("create", recipe=box_sides, tolerance=1e-6)[1]
        unsupervised = {
            "historical_cap": {"kind": "cap", "a": side, "xform": rot_z(30, (1, 2, 3))},
            "versioned_cap": versioned_cap,
            "sibling_caps": {"kind": "boolean", "op": "UNION",
                             "a": {"kind": "cap", "a": side},
                             "b": {"kind": "cap", "a": side, "xform": rot_z(0, (3.0, 0.0, 1.0))}},
            "tapered_closed": {"kind": "extrusion", "profile": CIRCLE, "dir": [0, 0, 4], "draft": 10.0},
            "tapered_square_flip": {"kind": "extrusion", "profile": RECT_XY, "dir": [0, 0, 3],
                                    "draft": 8.0, "flip": True, "corners": "Sharp"},
        }
        plain = {
            "sweep1_parallel": dict(parallel, xform=scale(1.5, 1.0, 1.0)),
            "sweep1_freeform": freeform,
            "join_exact": join,
            "tapered_open_arc": {"kind": "extrusion", "profile": ARC, "dir": [0, 0, 2], "draft": 5.0},
            "native_master_wrapper": {"kind": "boolean", "op": "UNION",
                                      "a": K.native_master_recipe(K.from_recipe(BOX)),
                                      "b": {"kind": "sphere", "radius": 4.0}},
        }
        for name, recipe in {**plain, **unsupervised}.items():
            with self.subTest(name):
                expected = python_bytes(recipe)
                result = native_geometry.replay_recipe(json.dumps(recipe), supervised=True)
                self.assertTrue(result.ok, f"{name}: {result.kind} {result.status} {result.detail}")
                self.assertEqual(transported(result.data), expected, f"{name}: bytes differ")
        for name, recipe in plain.items():
            with self.subTest("unsupervised " + name):
                self.assertTrue(native(recipe).ok, name)
        for name, recipe in unsupervised.items():
            with self.subTest("refused unsupervised " + name):
                result = native(recipe)
                self.assertTrue(result.refused, f"{name}: {result.kind}")
                self.assertIn("supervised worker", result.detail)
        capped_shape = K.shape_from_bytes(
            native_geometry.replay_recipe(json.dumps(unsupervised["tapered_closed"]), supervised=True).data)
        self.assertTrue(K.is_airtight(capped_shape))
        bad_wrapper = dict(K.native_master_recipe(K.from_recipe(BOX)), wrapper_type="TopoDS_Face")
        self.assertEqual(native(bad_wrapper).kind, "error")
        stale = dict(join, tolerance=0.02, operands=join["operands"][:1] + join["operands"][:1])
        self.assertFalse(native(stale).ok)

    def test_versioned_cap_of_curved_surface_binds(self):
        """Regression: Cap of an extruded circle used to refuse its own frozen binding (-7)
        because the rebuilt result was compared before the BinTools read the frozen one had."""
        from narwhal3d import cap_worker
        side = {"kind": "extrusion", "profile": CIRCLE, "dir": [0, 0, 5], "solid": False}
        shape, recipe = cap_worker.submit("create", recipe=side, tolerance=1e-6)
        self.assertTrue(K.is_airtight(shape))
        self.assertAlmostEqual(K.volume(shape), math.pi * 9.0 * 5.0, places=8)
        self.assertEqual(recipe["version"], 1)
        replayed = K.from_recipe(recipe)
        self.assertEqual(K.face_types(replayed), {"CYLINDER": 1, "PLANE": 2})
        tampered = dict(recipe, result=K.native_master_recipe(K.from_recipe(
            {"kind": "cylinder", "radius": 3.0, "height": 5.0001})))
        with self.assertRaises(K.KernelError):
            K.from_recipe(tampered)

    def test_native_master_passthrough(self):
        source = K.from_recipe(CASES["nested_tree_with_outer_xform"])
        data = K.shape_to_bytes(source, triangles=False)
        recipe = {"kind": "boolean", "op": "UNION",
                  "a": {"kind": "native_master", "encoding": "OCCT BinTools",
                        "data": base64.b64encode(data).decode("ascii")},
                  "b": {"kind": "sphere", "radius": 3.0}}
        result = native(recipe)
        self.assertTrue(result.ok, result.detail)
        self.assertEqual(transported(result.data), python_bytes(recipe))

    def test_exact_measurements(self):
        # Closed forms, independent of the Python kernel: no facets, exact volumes.
        cyl = K.shape_from_bytes(native(CASES["cylinder"]).data)
        self.assertEqual(K.face_types(cyl), {"CYLINDER": 1, "PLANE": 2})
        self.assertAlmostEqual(K.volume(cyl), math.pi * 9.0 * 5.0, places=9)
        torus = K.shape_from_bytes(native(CASES["torus"]).data)
        self.assertEqual(K.face_types(torus), {"TORUS": 1})
        self.assertAlmostEqual(K.volume(torus), 2 * math.pi ** 2 * 5.0 * 1.25 ** 2, places=8)
        slot = K.shape_from_bytes(native(CASES["extrude_kinked_square"]).data)
        # Degree-1 B-spline sides extrude to exact surfaces of linear extrusion, one per kink.
        self.assertEqual(K.face_types(slot), {"EXTRUSION": 4, "PLANE": 2})
        self.assertAlmostEqual(K.volume(slot), 72.0, places=9)
        ring = K.shape_from_bytes(native(CASES["revolve_rectangle_full"]).data)
        self.assertTrue(K.is_airtight(ring))
        self.assertAlmostEqual(K.volume(ring), math.pi * (16 - 4) * 3, places=8)
        tube = K.shape_from_bytes(native(CASES["tube"]).data)
        self.assertEqual(K.face_types(tube), {"CYLINDER": 2, "PLANE": 2})
        self.assertAlmostEqual(K.volume(tube), math.pi * 8.0 * (25.0 - 12.25), places=8)
        box = K.shape_from_bytes(native(CASES["nonuniform_box"]).data)
        self.assertEqual(K.face_types(box), {"PLANE": 6})
        self.assertAlmostEqual(K.volume(box), 128.0, places=9)

    def test_unsupported_kinds_refused_by_name(self):
        profile = {"ctype": "circle", "center": [0, 0, 0], "normal": [0, 0, 1], "radius": 3.0}
        for recipe, name in (({"kind": "loft", "curves": [profile, profile]}, "loft"),
                             ({"kind": "extrusion", "profile": profile, "dir": [0, 0, 5], "draft": 5.0},
                              "extrusion"),
                             ({"kind": "boolean", "op": "UNION", "a": BOX,
                               "b": {"kind": "fillet", "a": BOX, "size": -1.0}}, "fillet")):
            result = native(recipe)
            self.assertTrue(result.refused, result.kind)
            self.assertEqual(result.status, native_geometry.STATUS_RECIPE_REFUSED)
            self.assertIn(repr(name).replace("'", '"'), result.detail)

    def test_malformed_and_kernel_failures_are_explicit(self):
        bad = native({"kind": "box", "dx": 1.0, "dy": 2.0})
        self.assertTrue(bad.refused)
        self.assertIn("missing 'dz'", bad.detail)
        # Disjoint operands: the boolean yields no solid, an explicit failure in both engines.
        disjoint = {"kind": "boolean", "op": "INTERSECTION", "a": BOX,
                    "b": {"kind": "sphere", "radius": 1.0, "xform": rot_z(0, (500.0, 0.0, 0.0))}}
        with self.assertRaises(K.KernelError):
            K.from_recipe(disjoint)
        failed = native(disjoint)
        self.assertEqual(failed.kind, "error")
        self.assertIn('"boolean"', failed.detail)


class NativeStepExport(unittest.TestCase):
    """Native STEP export writes the file occt_backend.export_step writes."""

    @staticmethod
    def normalized(data):
        import re
        data = re.sub(rb"'\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}'", b"'<time>'", data)
        # The writer numbers each export and assembly usage in the process ("... 8.0 2'",
        # NEXT_ASSEMBLY_USAGE_OCCURRENCE('3'): both files now come from the same native
        # writer, so those counters differ between them.
        data = re.sub(rb"(STEP translator \d+\.\d+) \d+(?:\.\d+)*'", rb"\1 <n>'", data)
        return re.sub(rb"NEXT_ASSEMBLY_USAGE_OCCURRENCE\('\d+'", b"NEXT_ASSEMBLY_USAGE_OCCURRENCE('<n>'", data)

    def test_identical_to_python_export(self):
        import tempfile
        if not native_geometry.step_export_available():
            raise RuntimeError("native STEP export unavailable")
        # Both engines export the same input: the master as it is stored and transported.
        shapes = {name: K.shape_from_bytes(K.shape_to_bytes(K.from_recipe(CASES[name]), triangles=False))
                  for name in
                  ("difference", "torus", "nonuniform_cylinder", "union_two_extruded_circles",
                   "extrude_open_arc_surface", "planar_face_with_hole", "prism_boundary_only")}
        # Unit-static restoration is checked in Rust (step.rs): Python's OCP may load a
        # different OCCT copy whose statics it cannot see.
        for name, shape in shapes.items():
            for unit in ("MM", "INCH", "M"):
                with self.subTest(f"{name} {unit}"):
                    with tempfile.TemporaryDirectory() as tmp:
                        path = str(Path(tmp) / "out.step")
                        K.export_step(shape, path, unit)
                        expected = Path(path).read_bytes()
                    result = native_geometry.export_step(K.shape_to_bytes(shape, triangles=False), unit)
                    self.assertTrue(result.ok, result.detail)
                    self.assertEqual(self.normalized(result.data), self.normalized(expected))
        drilled = native_geometry.export_step(K.shape_to_bytes(shapes["difference"], triangles=False))
        self.assertIn(b"CYLINDRICAL_SURFACE", drilled.data)
        inch = native_geometry.export_step(K.shape_to_bytes(K.from_recipe(BOX), triangles=False), "INCH")
        self.assertIn(b"INCH", inch.data)
        for bad in (("MM", b""), ("PARSEC", K.shape_to_bytes(K.from_recipe(BOX), triangles=False)),
                    ("MM", b"not a brep")):
            self.assertFalse(native_geometry.export_step(bad[1], bad[0]).ok, bad[0])


class DocumentReplays(unittest.TestCase):
    """Opening a document replays its independent recipes side by side, with no visible trace."""

    @classmethod
    def setUpClass(cls):
        import rhino3dm as r3
        from narwhal3d import bridge, kernel
        cls.bridge, cls.kernel = bridge, kernel
        recipes = [CASES[name] for name in (
            "difference", "torus", "union_two_extruded_circles", "planar_face_with_hole")]
        # A recipe that fails, then one with an operation that must run alone.
        recipes.insert(1, {"kind": "boolean", "op": "INTERSECTION", "a": BOX,
                           "b": {**CYL, "xform": rot_z(0, (500.0, 0.0, 0.0))}})
        recipes.insert(3, {"kind": "fillet", "a": BOX, "edges": [1], "size": 1.0})
        recipes.append(CASES["difference"])
        cls.recipes = recipes
        cls.saved = []
        for recipe in recipes:
            geom = r3.Brep.CreateFromBox(r3.Box(r3.BoundingBox(0, 0, 0, 1, 2, 3)))
            kernel.register_master(geom, K.from_recipe(BOX))
            kernel.record_recipe(geom, recipe)
            cls.saved.append(geom.Encode())
        cls.decode = staticmethod(lambda data: r3.CommonObject.Decode(data))

    def open(self, threads, **settings):
        """Open the document; its masters' exact bytes, the recipes replayed alone, the batches."""
        from unittest import mock
        self.kernel.forget_masters()
        geoms = [self.decode(data) for data in self.saved]
        alone, batches = [], []
        single, several = K.from_recipe, native_geometry.replay_recipes

        def one(recipe):
            alone.append(recipe)
            return single(recipe)

        def batch(recipes, *limits):
            batches.append(list(recipes))
            return several(recipes, *limits)

        with mock.patch.object(K, "from_recipe", one), \
                mock.patch.object(native_geometry, "replay_recipes", batch), \
                mock.patch.multiple(self.bridge, _replay_threads=lambda: threads,
                                    adopt_brep=lambda *_a, **_k: False, **settings):
            counts = self.bridge.rehydrate_document(geoms)
        masters = [self.kernel.master_of(geom) for geom in geoms]
        return (counts, [shape and K.shape_to_bytes(shape, triangles=False) for shape in masters],
                alone, batches)

    def test_the_document_is_the_same_as_one_at_a_time(self):
        counts, masters, alone, batches = self.open(0)
        self.assertEqual(counts, (6, 1))
        self.assertEqual([m is None for m in masters], [i == 1 for i in range(7)])
        self.assertEqual((alone, batches), (self.recipes, []))
        for threads in (2, 4):
            parallel = self.open(threads)
            self.assertEqual(parallel[:2], (counts, masters))
            # Only the failure, so that it is its own object's, and the fillet ran alone.
            self.assertEqual(parallel[2], [self.recipes[1], self.recipes[3]])
            self.assertEqual([list(map(json.loads, b)) for b in parallel[3]], [self.recipes])

    def test_a_window_bounds_what_is_gathered(self):
        size = max(len(json.dumps(recipe)) for recipe in self.recipes)
        counts, masters, _alone, batches = self.open(4, REPLAY_WINDOW_BYTES=size)
        self.assertEqual((counts, masters), self.open(0)[:2])
        self.assertGreater(len(batches), 1)
        for batch in batches:
            self.assertLess(sum(map(len, batch[:-1])), size)
        counts, masters, alone, _batches = self.open(4, REPLAY_KEEP_BYTES=1)
        self.assertEqual((counts, masters), self.open(0)[:2])
        self.assertEqual(alone, self.recipes)

    def test_little_free_memory_means_one_at_a_time(self):
        from unittest import mock
        b = self.bridge
        for spare, expected in ((0, 0), (1, 1), (2, 2), (99, b.REPLAY_THREADS)):
            room = b.PREFETCH_MEMORY_RESERVE + spare * b.REPLAY_THREAD_BYTES
            with mock.patch.object(b, "_memory_available", lambda room=room: room), \
                    mock.patch("os.cpu_count", lambda: 64):
                self.assertEqual(b._replay_threads(), expected)

    def test_every_case_matches_its_single_replay_or_is_left_alone(self):
        cases = [*CASES.values(), *({**c, "xform": rot_z(31, (1, 2, 3))} for c in CASES.values()
                                    if "xform" not in c),
                 self.recipes[1], {"kind": "cone", "radius": 2.0}]
        single = [native(case) for case in cases]
        ran = 0
        for result, one, case in zip(native_geometry.replay_recipes(
                [json.dumps(case) for case in cases], 4, 1 << 28), single, cases, strict=True):
            if result.status == native_geometry.STATUS_REPLAY_DEFERRED:
                self.assertIsNone(result.data)
                continue
            ran += 1
            self.assertEqual((result.kind, result.data, result.detail),
                             (one.kind, one.data, one.detail), case)
        self.assertGreater(ran, len(cases) // 3)


if __name__ == "__main__":
    unittest.main()
