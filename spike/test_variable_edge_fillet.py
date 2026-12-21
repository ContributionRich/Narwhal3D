"""Exact independent-end fillet acceptance; no Blender, GUI, builds or full suite.

Run with bundled Python, PYTHONPATH=vendor/occt and the documented OCCT LD_LIBRARY_PATH.
Use -B: mutations are compiled from source in memory, never written into shared modules.
"""
import copy
import inspect
import json
import math

from pathlib import Path
import subprocess
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg

import rhino3dm as r3
from narwhal3d import bridge
from narwhal3d import kernel
from narwhal3d.kernel import occt_backend as ob


def blend_degrees(shape):
    """Independent native oracle (`cap_surface_witness_v1` mode 0): ``(u degree, v degree)``
    of the ONE B-spline face of `shape`; refused when there is none or more than one."""
    import ctypes
    from narwhal3d import native_geometry
    data = ob.shape_to_bytes(shape, triangles=False)
    out = (ctypes.c_double * 8)()
    with native_geometry._lock:
        fn = native_geometry._load_locked().library.narwhal_geometry_core_cap_surface_witness_v1
        fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t,
                       ctypes.c_uint32, ctypes.POINTER(ctypes.c_double)]
        fn.restype = ctypes.c_int32
        status = fn(data, len(data), data, len(data), 0, out)
    assert status == 0, f"native B-spline degree witness refused ({status})"
    return out[0], out[1]


def endpoint_witness(shape, anchors, radii):
    """Independent oracle: the box's cap contact vertices are exactly radius from its corner.

    Both ends are measured in WORLD space on the finished master, not its recipe or builder.
    Volume alone cannot distinguish swapped ends. This works after rigid moves/rotations.
    """
    vertices = [tuple(ob.vertex_at(shape, i))
                for i in range(1, len(ob._unique_vertices(shape)) + 1)]
    a, b = anchors
    length = math.dist(a, b)
    axis = [(b[i] - a[i]) / length for i in range(3)]
    measured = []
    for end, radius in zip(anchors, radii):
        on_cap = [p for p in vertices
                  if abs(sum((p[i] - end[i]) * axis[i] for i in range(3))) < 1e-6]
        assert on_cap, "no vertices on the original endpoint plane"
        distance = min(math.dist(p, end) for p in on_cap)
        assert abs(distance - radius) < 1e-6, (
            f"endpoint {end}: radius witness {distance}, expected {radius}")
        measured.append(distance)
    return measured


def smooth_solid(shape):
    assert ob.is_valid(shape), "invalid OCCT master"
    assert ob.is_airtight(shape), "non-airtight OCCT master"
    assert ob.face_types(shape) == {"PLANE": 6, "BSPLINE": 1}, ob.face_types(shape)
    udegree, vdegree = blend_degrees(shape)
    assert udegree >= 2 and vdegree >= 2, "faceted/ruled blend"


def source_box():
    return bridge.make_box((0, 0, 0), (10, 10, 0), 10)


def variable_box():
    source = source_box()
    anchors = bridge.bevel_edge_endpoints_occt(source, [1])[1]
    result = bridge.bevel_edges_occt(source, 1, edge_radii={1: (0.5, 1.5)})
    assert result is not None, bridge.last_occt_decline()
    return source, result, anchors


def transformed_anchors(anchors, xform):
    out = []
    for point in anchors:
        p = r3.Point3d(*point)
        p.Transform(xform)
        out.append([p.X, p.Y, p.Z])
    return out


class SectionPreviewTests(unittest.TestCase):
    def check_sections(self, records, anchors, radii):
        self.assertEqual(len(records), 2)
        for record, anchor, radius in zip(records, anchors, radii):
            self.assertLess(math.dist(record["anchor"], anchor), 1e-8)
            self.assertAlmostEqual(record["radius"], radius, places=8)
            arc = record["curve"]
            self.assertEqual(arc["ctype"], "arc")
            self.assertEqual(arc["center"], record["circle_center"])
            self.assertAlmostEqual(arc["radius"], radius, places=8)
            self.assertAlmostEqual(arc["end"] - arc["start"], math.pi / 2, places=8)
            curve = bridge.curve_from_recipe(arc)
            self.assertTrue(curve.IsValid and curve.IsRational)
            self.assertEqual(curve.Degree, 2)
            for point in (curve.PointAtStart, curve.PointAtEnd):
                p = [point.X, point.Y, point.Z]
                # On a right-angle box, exact contact points are r away from the source corner.
                self.assertAlmostEqual(math.dist(p, anchor), radius, places=7)
                self.assertAlmostEqual(math.dist(p, arc["center"]), radius, places=7)
            self.assertAlmostEqual(math.dist(record["grip_point"], arc["center"]), radius, places=8)
            middle = curve.PointAt((curve.Domain.T0 + curve.Domain.T1) / 2)
            self.assertLess(math.dist(record["grip_point"], [middle.X, middle.Y, middle.Z]), 1e-7)

    def test_constant_and_variable_sections_all_box_orientations(self):
        source = source_box()
        anchors = bridge.bevel_edge_endpoints_occt(source, range(1, 13))
        for index, ends in anchors.items():
            for radii in (None, {index: (0.5, 1.5)}):
                with self.subTest(edge=index, variable=radii is not None):
                    records = bridge.bevel_edge_sections_occt(source, 0.8, [index], edge_radii=radii)
                    self.assertIsNotNone(records, bridge.last_occt_decline())
                    self.assertEqual(set(records), {index})
                    self.check_sections(records[index], ends, (0.5, 1.5) if radii else (0.8, 0.8))
        # Multiple independent edges, with a default radius on the second one.
        other = next(i for i, (a, b) in anchors.items()
                     if a[:2] == [10.0, 10.0] and b[:2] == [10.0, 10.0])
        records = bridge.bevel_edge_sections_occt(source, 0.8, [other, 1],
                                                  edge_radii={1: (0.5, 1.5)})
        self.assertIsNotNone(records, bridge.last_occt_decline())
        self.check_sections(records[1], anchors[1], (0.5, 1.5))
        self.check_sections(records[other], anchors[other], (0.8, 0.8))

    def test_preview_no_never_builds_candidate_or_mesh(self):
        from contextlib import ExitStack
        source = source_box()
        shape = bridge._occt_operand(source)
        kernel.register_master(source, shape)
        anchors = bridge.bevel_edge_endpoints_occt(source, [1])[1]
        registry = kernel.master_registry_snapshot()
        before = ob.shape_to_bytes(shape, triangles=False)
        calls = []

        class NoPythonKernelBindings:
            """Any import of the old OCCT Python bindings during Preview=No is recorded."""
            def find_spec(self, name, path=None, target=None):
                if name == "OCP" or name.startswith("OCP."):
                    calls.append(name)
                    raise ImportError(f"Preview=No must not import {name}")
                return None
        with ExitStack() as stack:
            # Hide already-loaded binding modules too, so any import reaches the blocker.
            stack.enter_context(patch.dict(sys.modules))
            for name in [n for n in sys.modules if n == "OCP" or n.startswith("OCP.")]:
                del sys.modules[name]
            stack.enter_context(patch.object(sys, "meta_path", [NoPythonKernelBindings(), *sys.meta_path]))
            for module, name in [(ob, "bevel_edges"), (ob, "from_recipe"), (ob, "tessellate"),
                                 (bridge, "_proxy_from_occt"), (kernel, "register_master")]:
                stack.enter_context(patch.object(module, name,
                                                side_effect=AssertionError(f"unexpected {name}")))
            records = bridge.bevel_edge_sections_occt(source, 1, [1], edge_radii={1: (0.5, 1.5)})
            self.assertIsNotNone(records, bridge.last_occt_decline())
            self.check_sections(records[1], anchors, (0.5, 1.5))
            # Cached results hold plain geometry metadata, not a lazy builder or solid candidate.
            self.assertEqual(json.loads(json.dumps(records))["1"], records[1])
        # No Python kernel binding is used at all: sections come from the native
        # Simulate-only query (recipe_bevels.inc narwhal_occt_adapter_replay_bevel_sections).
        self.assertEqual(calls, [])
        self.assertEqual(kernel.master_registry_snapshot(), registry)
        self.assertEqual(ob.shape_to_bytes(shape, triangles=False), before)

    def test_section_anchors_after_reverse_reorder_and_move(self):
        source = source_box()
        move = r3.Transform.Translation(37, -21, 6)
        source = bridge.transform_geometry(source, move)
        anchors = bridge.bevel_edge_endpoints_occt(source, [1])[1]
        # The sections are computed natively from the exact master (MapShapes edge order);
        # the old reordering patch of the Python `_unique_edges` no longer reaches them.
        # Orientation still comes from the supplied anchors, checked both ways below.
        records = bridge.bevel_edge_sections_occt(source, 1, [1],
            edge_radii={1: (0.5, 1.5)}, edge_endpoints={1: anchors})
        self.assertIsNotNone(records, bridge.last_occt_decline())
        self.check_sections(records[1], anchors, (0.5, 1.5))
        reversed_anchors = list(reversed(anchors))
        records = bridge.bevel_edge_sections_occt(source, 1, [1],
            edge_radii={1: (0.5, 1.5)}, edge_endpoints={1: reversed_anchors})
        self.assertIsNotNone(records, bridge.last_occt_decline())
        self.check_sections(records[1], reversed_anchors, (0.5, 1.5))
        # The section-order mutant now lives in native code: in recipe_bevels.rs
        # `bevel_sections`, ignoring `reversed[k]` (never `order.reverse()`) makes the
        # check_sections oracle below go RED for these reversed anchors.
        restored = bridge.bevel_edge_sections_occt(source, 1, [1],
            edge_radii={1: (0.5, 1.5)}, edge_endpoints={1: reversed_anchors})
        self.check_sections(restored[1], reversed_anchors, (0.5, 1.5))

    def test_ambiguous_section_preview_refuses_and_clears_reason_on_success(self):
        cylinder = ob.from_recipe({"kind": "cylinder", "radius": 5, "height": 10})
        ends = ob.bevel_edge_endpoints(cylinder, range(1, len(ob._unique_edges(cylinder)) + 1))
        rim = next(i for i, (a, b) in ends.items() if math.dist(a, b) < 1e-8)
        with self.assertRaisesRegex(ob.KernelError, "closed contour"):
            ob.bevel_edge_sections(cylinder, 0.5, [rim])
        source = source_box()
        self.assertIsNone(bridge.bevel_edge_sections_occt(source, 0.5, [1],
            edge_endpoints={1: [[30, 0, 0], [30, 0, 10]]}))
        self.assertIn("do not match", bridge.last_occt_decline())
        self.assertIsNone(bridge.bevel_edge_sections_occt(source, 0.5, []))
        self.assertIn("no edges", bridge.last_occt_decline())
        self.assertIsNotNone(bridge.bevel_edge_sections_occt(source, 0.5, [1]))
        self.assertIsNone(bridge.last_occt_decline())


class VariableFilletTests(unittest.TestCase):
    def test_exact_master_recipe_and_input_unchanged(self):
        source = source_box()
        master = bridge._occt_operand(source)
        before = ob.shape_to_bytes(master, triangles=False)
        recipe_before = kernel.recipe_of(source)
        strings_before = source.GetUserStrings()
        anchors = bridge.bevel_edge_endpoints_occt(source, [1])[1]
        result = bridge.bevel_edges_occt(source, 1, edge_radii=[(1, (0.5, 1.5))])
        self.assertIsNotNone(result, bridge.last_occt_decline())
        smooth_solid(kernel.master_of(result))
        endpoint_witness(kernel.master_of(result), anchors, (0.5, 1.5))
        self.assertIsNone(kernel.honesty_problem(result))
        self.assertEqual(kernel.representation_of(result), kernel.ANALYTIC_MASTER)
        recipe = kernel.recipe_of(result)
        self.assertEqual(recipe["edges"], [1])
        self.assertEqual(recipe["edge_radii"], [[0.5, 1.5]])
        self.assertEqual(recipe["edge_endpoints"], [anchors])
        self.assertEqual(len(recipe["edge_targets"]), 1)
        replay = ob.from_recipe(json.loads(json.dumps(recipe)))
        smooth_solid(replay)
        endpoint_witness(replay, anchors, (0.5, 1.5))
        self.assertEqual(ob.shape_to_bytes(master, triangles=False), before)
        self.assertEqual(kernel.recipe_of(source), recipe_before)
        self.assertEqual(source.GetUserStrings(), strings_before)
        print("MEASURED variable master: 6 PLANE + 1 BSPLINE; endpoint radii 0.5, 1.5")

    def test_every_box_edge_and_multiple_independent_edges(self):
        source = ob.from_recipe({"kind": "box", "dx": 10, "dy": 10, "dz": 10})
        anchors = ob.bevel_edge_endpoints(source, range(1, 13))
        for index, ends in anchors.items():
            with self.subTest(edge=index):
                result = ob.bevel_edges(source, 1, edge_radii={index: (0.5, 1.5)})
                smooth_solid(result)
                endpoint_witness(result, ends, (0.5, 1.5))
        # Opposite vertical corners; selection and mapping iteration orders intentionally differ.
        other = next(i for i, (a, b) in anchors.items()
                     if a[:2] == [10.0, 10.0] and b[:2] == [10.0, 10.0])
        result = ob.bevel_edges(source, 1, [other, 1],
                               edge_radii=[(1, (0.5, 1.5)), (other, (0.8, 1.2))])
        self.assertTrue(ob.is_valid(result) and ob.is_airtight(result))
        endpoint_witness(result, anchors[1], (0.5, 1.5))
        endpoint_witness(result, anchors[other], (0.8, 1.2))

    def test_mixed_default_radius_recipe(self):
        source = source_box()
        shape = bridge._occt_operand(source)
        anchors = ob.bevel_edge_endpoints(shape, range(1, 13))
        other = next(i for i, (a, b) in anchors.items()
                     if a[:2] == [10.0, 10.0] and b[:2] == [10.0, 10.0])
        result = bridge.bevel_edges_occt(source, 0.8, edge_indices=[other, 1, other],
                                        edge_radii={1: (0.5, 1.5)},
                                        edge_endpoints={1: anchors[1]})
        self.assertIsNotNone(result, bridge.last_occt_decline())
        recipe = kernel.recipe_of(result)
        self.assertEqual(recipe["edges"], [other, 1])
        self.assertEqual(recipe["edge_radii"], [[0.8, 0.8], [0.5, 1.5]])
        for candidate in (kernel.master_of(result), ob.from_recipe(recipe)):
            self.assertTrue(ob.is_valid(candidate) and ob.is_airtight(candidate))
            endpoint_witness(candidate, anchors[1], (0.5, 1.5))
            endpoint_witness(candidate, anchors[other], (0.8, 0.8))

    def test_scalar_compatibility(self):
        source = source_box()
        scalar = bridge.bevel_edges_occt(source, 0.5, edge_indices=[1])
        self.assertIsNotNone(scalar, bridge.last_occt_decline())
        shape = kernel.master_of(scalar)
        self.assertEqual(ob.face_types(shape), {"PLANE": 6, "CYLINDER": 1})
        recipe = kernel.recipe_of(scalar)
        self.assertNotIn("edge_radii", recipe)
        self.assertEqual(ob.face_types(ob.from_recipe(recipe)), ob.face_types(shape))
        legacy = copy.deepcopy(recipe)
        del legacy["edge_targets"]
        self.assertEqual(ob.face_types(ob.from_recipe(legacy)), ob.face_types(shape))
        constant = ob.bevel_edges(bridge._occt_operand(source), 1, edge_radii={1: (0.5, 0.5)})
        self.assertEqual(ob.face_types(constant), ob.face_types(shape))
        all_edges = ob.bevel_edges(ob.from_recipe({"kind": "box", "dx": 10, "dy": 10, "dz": 10}), 0.5)
        self.assertEqual(ob.face_types(all_edges), {"PLANE": 6, "CYLINDER": 12, "SPHERE": 8})
        self.assertTrue(ob.is_airtight(all_edges))
        cylinder = ob.from_recipe({"kind": "cylinder", "radius": 5, "height": 10})
        ends = ob.bevel_edge_endpoints(cylinder, range(1, len(ob._unique_edges(cylinder)) + 1))
        rim = next(i for i, (a, b) in ends.items() if math.dist(a, b) < 1e-8)
        rounded = ob.bevel_edges(cylinder, 0.5, [rim])
        self.assertTrue(ob.is_valid(rounded) and ob.is_airtight(rounded))
        self.assertIn("TORUS", ob.face_types(rounded))

    def test_reordered_and_reversed_topology_replay(self):
        """The same box built as an EXTRUSION numbers and orients its edges differently in
        the native map. Radius ends follow the world anchors, not the edge index or the
        edge's walking direction, in the live call and in a fresh replay of its recipe."""
        box = ob.from_recipe({"kind": "box", "dx": 10, "dy": 10, "dz": 10})
        extruded = ob.from_recipe({"kind": "extrusion", "dir": [0, 0, 10], "solid": True,
                                   "profile": {"ctype": "polyline", "points": [
                                       [10, 10, 0], [0, 10, 0], [0, 0, 0], [10, 0, 0],
                                       [10, 10, 0]]}})
        box_ends = ob.bevel_edge_endpoints(box, range(1, 13))
        ext_ends = ob.bevel_edge_endpoints(extruded, range(1, 13))
        # A box edge whose extrusion twin has another id AND runs the other way.
        pairs = [(b, j) for b, (p, q) in box_ends.items() for j, (c, d) in ext_ends.items()
                 if j != b and [p, q] == [d, c]]
        self.assertTrue(pairs, "the fixture must exercise reordered, reversed topology")
        b, j = pairs[0]
        anchors = box_ends[b]
        radii = (0.5, 1.5)
        on_box = ob.bevel_edges(box, 1, edge_radii={b: radii})
        smooth_solid(on_box)
        endpoint_witness(on_box, anchors, radii)
        recipes = []
        real_from_recipe = ob.from_recipe

        def spy(recipe, *args, **kwargs):
            recipes.append(copy.deepcopy(recipe))
            return real_from_recipe(recipe, *args, **kwargs)

        with patch.object(ob, "from_recipe", spy):
            live = ob.bevel_edges(extruded, 1, edge_radii={j: radii},
                                  edge_endpoints={j: anchors})
        smooth_solid(live)
        endpoint_witness(live, anchors, radii)
        self.assertEqual(recipes[-1]["edges"], [j])
        # A fresh native replay of the recorded recipe keeps the anchored ends.
        replay = ob.from_recipe(recipes[-1])
        smooth_solid(replay)
        endpoint_witness(replay, anchors, radii)
        self.assertAlmostEqual(ob.volume(replay), ob.volume(on_box), places=9)

    def test_transform_before_and_after_fillet_and_fresh_file_reload(self):
        source = source_box()
        source = bridge.transform_geometry(source, r3.Transform.Rotation(
            math.pi, r3.Vector3d(0, 0, 1), r3.Point3d(0, 0, 0)))
        source = bridge.transform_geometry(source, r3.Transform.Translation(100, 20, 3))
        anchors = bridge.bevel_edge_endpoints_occt(source, [1])[1]
        result = bridge.bevel_edges_occt(source, 1, edge_radii={1: (0.5, 1.5)})
        self.assertIsNotNone(result, bridge.last_occt_decline())
        xform = r3.Transform.Rotation(math.pi, r3.Vector3d(1, 0, 0), r3.Point3d(0, 0, 0))
        result = bridge.transform_geometry(result, xform)
        anchors = transformed_anchors(anchors, xform)
        move = r3.Transform.Translation(7, -9, 13)
        result = bridge.transform_geometry(result, move)
        anchors = transformed_anchors(anchors, move)
        recipe = kernel.recipe_of(result)
        endpoint_witness(kernel.master_of(result), anchors, (0.5, 1.5))
        endpoint_witness(ob.from_recipe(recipe), anchors, (0.5, 1.5))
        with tempfile.TemporaryDirectory(prefix="variable-fillet-") as directory:
            path = Path(directory) / "fillet.3dm"
            expected = Path(directory) / "expected.json"
            doc = r3.File3dm()
            doc.Objects.AddBrep(result, r3.ObjectAttributes())
            self.assertTrue(doc.Write(str(path), 8))
            expected.write_text(json.dumps({"anchors": anchors, "recipe": recipe}))
            loaded = r3.File3dm.Read(str(path)).Objects[0].Geometry
            self.assertEqual(kernel.recipe_of(loaded), recipe)
            self.assertTrue(bridge.rehydrate_master(loaded))
            endpoint_witness(kernel.master_of(loaded), anchors, (0.5, 1.5))
            child = subprocess.run([sys.executable, "-B", __file__, "--read", str(path),
                                    str(expected)], capture_output=True, text=True, timeout=60)
            self.assertEqual(child.returncode, 0, child.stdout + child.stderr)
            print(child.stdout.strip())

    def test_refusals_are_explicit_no_stale_candidate(self):
        source, good, _ = variable_box()
        self.assertIsNotNone(good)
        snapshot = kernel.master_registry_snapshot()
        original = ob.shape_to_bytes(bridge._occt_operand(source), triangles=False)
        # MEASURED: OCCT IsDone is true at R2=100, but its resulting shape is invalid.
        cases = [({1: (0.5, 100)}, "invalid or not airtight"),
                 ({1: (0, 1)}, "positive"), ({1: (-1, 1)}, "positive"),
                 ({1: (math.nan, 1)}, "finite"), ({1: (1, math.inf)}, "finite"),
                 ({99: (0.5, 1.5)}, "out of range"), ({}, "no endpoint"),
                 ([(1, (0.5, 1)), (1, (1, 2))], "duplicate")]
        for radii, reason in cases:
            with self.subTest(radii=radii):
                self.assertIsNone(bridge.bevel_edges_occt(source, 1, edge_radii=radii))
                self.assertIn(reason, bridge.last_occt_decline())
                self.assertEqual(kernel.master_registry_snapshot(), snapshot)
                self.assertEqual(ob.shape_to_bytes(bridge._occt_operand(source), triangles=False),
                                 original)
        self.assertIsNone(bridge.bevel_edges_occt(source, 1, chamfer=True,
                                                edge_radii={1: (0.5, 1.5)}))
        self.assertIn("one chamfer distance per edge", bridge.last_occt_decline())
        self.assertIsNone(bridge.bevel_edges_occt(source, 1, edge_indices=[2],
                                                edge_radii={1: (0.5, 1.5)}))
        self.assertIn("outside", bridge.last_occt_decline())
        self.assertIsNone(bridge.bevel_edges_occt(source, 1, edge_radii={1: (0.5, 1.5)},
                                                edge_endpoints={1: [[30, 0, 0], [30, 0, 10]]}))
        self.assertIn("do not match", bridge.last_occt_decline())
        again = bridge.bevel_edges_occt(source, 1, edge_radii={1: (0.5, 1.5)})
        self.assertIsNotNone(again)
        self.assertIsNone(bridge.last_occt_decline())
        recipe = kernel.recipe_of(again)
        del recipe["edge_endpoints"]
        with self.assertRaisesRegex(ob.KernelError, "malformed"):
            ob.from_recipe(recipe)

    def test_closed_and_multi_edge_contour_refusals(self):
        cylinder = ob.from_recipe({"kind": "cylinder", "radius": 5, "height": 10})
        ends = ob.bevel_edge_endpoints(cylinder, range(1, len(ob._unique_edges(cylinder)) + 1))
        rim = next(i for i, (a, b) in ends.items() if math.dist(a, b) < 1e-8)
        with self.assertRaisesRegex(ob.KernelError, "closed contour"):
            ob.bevel_edges(cylinder, 1, edge_radii={rim: (0.5, 1.5)})
        points = [(0, 0, 0), (0, 0, 5), (0, 0, 10), (0, 10, 10), (0, 10, 0)]
        loop = [{"ctype": "line", "a": list(points[i]), "b": list(points[(i + 1) % 5])}
                for i in range(5)]
        split = ob.from_recipe({"kind": "prism", "dir": [10, 0, 0], "both": False, "solid": True,
                                "a": {"kind": "planar_face", "loops": [loop]}})
        ends = ob.bevel_edge_endpoints(split, range(1, len(ob._unique_edges(split)) + 1))
        halves = [i for i, (a, b) in ends.items() if a[:2] == [0.0, 0.0] and b[:2] == [0.0, 0.0]]
        self.assertEqual(len(halves), 2)
        self.assertEqual(set(ob.bevel_affected_edges(split, 0.5, [halves[0]])), set(halves))
        with self.assertRaisesRegex(ob.KernelError, "multi-edge tangent contour"):
            ob.bevel_edge_sections(split, 0.5, [halves[0]])
        with self.assertRaisesRegex(ob.KernelError, "multi-edge tangent contour"):
            ob.bevel_edges(split, 1, edge_radii={halves[0]: (0.5, 1.5)})
        with self.assertRaisesRegex(ob.KernelError, "conflicting radius laws"):
            ob.bevel_edges(split, 1, edge_radii={halves[0]: (0.5, 0.5), halves[1]: (1, 1)})

    def test_live_variable_fillet_runs_the_native_law(self):
        """Live `bevel_edges` sets its radius law in native replay, not in Python.

        The collapse (R2=R1) and swap (R1<->R2) mutants now live in
        `native/geometry_core/src/recipe_bevels.rs` (`laws.extend([r0, r1])`); with either
        applied, the endpoint witness below goes RED. A Python `_set_bevel_laws` that raises
        is retired; `bevel_edge_sections` runs natively too (`bevel_sections`).
        """
        shape = ob.from_recipe({"kind": "box", "dx": 10, "dy": 10, "dz": 10})
        anchors = ob.bevel_edge_endpoints(shape, [1])[1]

        # The Python radius law (_set_bevel_laws) is retired; there is none to reach.
        self.assertFalse(hasattr(ob, "_set_bevel_laws"))
        result = ob.bevel_edges(shape, 1, edge_radii={1: (0.5, 1.5)})
        endpoint_witness(result, anchors, (0.5, 1.5))
        swapped = ob.bevel_edges(shape, 1, edge_radii={1: (1.5, 0.5)})
        with self.assertRaisesRegex(AssertionError, "radius witness"):
            endpoint_witness(swapped, anchors, (0.5, 1.5))


def read_fresh(path, expected_path):
    expected = json.loads(Path(expected_path).read_text())
    doc = r3.File3dm.Read(path)
    geom = doc.Objects[0].Geometry
    assert kernel.master_of(geom) is None, "fresh process unexpectedly has the saved master"
    assert kernel.recipe_of(geom) == expected["recipe"]
    assert bridge.rehydrate_master(geom), bridge.last_occt_decline()
    assert kernel.honesty_problem(geom) is None
    smooth_solid(kernel.master_of(geom))
    radii = endpoint_witness(kernel.master_of(geom), expected["anchors"], (0.5, 1.5))
    print(f"FRESH PROCESS .3dm replay: valid, airtight, smooth, endpoint witnesses {radii}")


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "--read":
        read_fresh(sys.argv[2], sys.argv[3])
    else:
        unittest.main(verbosity=2)
