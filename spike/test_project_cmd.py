"""Rust pure-core and command-wiring tests for `Project` options (Issue #48).

Covers:
- `Direction=View` (oblique projection using active viewport camera direction,
  explicit refusal when viewport camera is unavailable or parallel to CPlane).
- `OutputLayer` (`Current`, `Input`, `TargetObject`, and named layer routing,
  including explicit refusal of `TargetObject` without a target surface).
- `Loose=Yes` (dynamic `Target surface:` step, exact NURBS ray projection of
  control points and single points via Rust `native_project`, approximate label
  and measured `max deviation`, explicit refusal of triangulated proxies/meshes
  and missed rays).
- Single Undo step and rollback invariants.

Runs both standalone (Windows / no `rhino3dm`) and in Linux CI `PURE_SUITES`
(with real `rhino3dm`).
"""
from __future__ import annotations

import ast
import ctypes
import importlib.util
import math
import os
from pathlib import Path
import sys
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]
if "narwhal3d" not in sys.modules:
    _pkg = types.ModuleType("narwhal3d")
    _pkg.__path__ = [str(ROOT / "narwhal3d")]
    _pkg.__package__ = "narwhal3d"
    sys.modules["narwhal3d"] = _pkg

from narwhal3d import native_project  # noqa: E402

try:
    import rhino3dm as r3
    _HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    _HAVE_RHINO3DM = False


def _planar_patch_z(z: float):
    ku = [0.0, 1.0]
    kv = [0.0, 1.0]
    cvs = [
        -10.0, -10.0, z, 1.0,
        -10.0, 10.0, z, 1.0,
        10.0, -10.0, z, 1.0,
        10.0, 10.0, z, 1.0,
    ]
    return (1, 1, 2, 2, ku, kv, cvs)


def _parabolic_dome():
    """Exact degree 2x2 NURBS dome: z(x, y) = 4 - (x^2 + y^2) / 25 on [-5, 5]^2."""
    ku = [0.0, 0.0, 1.0, 1.0]
    kv = [0.0, 0.0, 1.0, 1.0]
    xs = [-5.0, 0.0, 5.0]
    ys = [-5.0, 0.0, 5.0]
    bx = [0.0, 2.0, 0.0]
    by = [0.0, 2.0, 0.0]
    cvs = []
    for i, x in enumerate(xs):
        for j, y in enumerate(ys):
            cvs.extend((x, y, 2.0 + bx[i] + by[j], 1.0))
    return (2, 2, 3, 3, ku, kv, cvs)


class ProjectNativeCoreTests(unittest.TestCase):
    def setUp(self):
        native_project._reset_for_tests()

    def test_direction_cplane_z_and_view_contract(self):
        before = native_project._native_calls
        d = native_project.resolve_direction("CPlaneZ", (0.0, 0.0, 3.0))
        self.assertEqual(native_project._native_calls, before + 1)
        self.assertAlmostEqual(d[0], 0.0, places=12)
        self.assertAlmostEqual(d[1], 0.0, places=12)
        self.assertAlmostEqual(d[2], 1.0, places=12)

        # Oblique View direction normalizes cleanly.
        v = native_project.resolve_direction(
            "View", (0.0, 0.0, 1.0), (1.0, 0.0, -1.0), check_plane_angle=True
        )
        inv_s2 = 1.0 / math.sqrt(2.0)
        self.assertAlmostEqual(v[0], inv_s2, places=12)
        self.assertAlmostEqual(v[1], 0.0, places=12)
        self.assertAlmostEqual(v[2], -inv_s2, places=12)

        # Perspective viewport refuses Direction=View by name (OURS:),
        # while Direction=CPlaneZ still succeeds in a perspective viewport.
        with self.assertRaisesRegex(ValueError, "perspective viewport is not implemented yet"):
            native_project.resolve_direction(
                "View",
                (0.0, 0.0, 1.0),
                (0.0, 0.0, -1.0),
                check_plane_angle=True,
                is_perspective=True,
            )
        d_persp = native_project.resolve_direction(
            "CPlaneZ",
            (0.0, 0.0, 3.0),
            (0.0, 0.0, -1.0),
            check_plane_angle=True,
            is_perspective=True,
        )
        self.assertAlmostEqual(d_persp[2], 1.0, places=12)

        # View without camera refuses cleanly.
        with self.assertRaisesRegex(ValueError, "viewport camera"):
            native_project.resolve_direction("View", (0.0, 0.0, 1.0), None)

        # View parallel to CPlane refuses when check_plane_angle=True.
        with self.assertRaisesRegex(ValueError, "construction plane"):
            native_project.resolve_direction(
                "View", (0.0, 0.0, 1.0), (1.0, 2.0, 0.0), check_plane_angle=True
            )

        # Horizontal View is permitted for surface projection (check_plane_angle=False).
        vh = native_project.resolve_direction(
            "View", (0.0, 0.0, 1.0), (3.0, 4.0, 0.0), check_plane_angle=False
        )
        self.assertAlmostEqual(vh[0], 0.6, places=12)
        self.assertAlmostEqual(vh[1], 0.8, places=12)
        self.assertAlmostEqual(vh[2], 0.0, places=12)

    def test_plane_projection_matrix_and_point_front_and_rotated_view(self):
        def _apply(mat, p):
            return (
                mat[0] * p[0] + mat[1] * p[1] + mat[2] * p[2] + mat[3],
                mat[4] * p[0] + mat[5] * p[1] + mat[6] * p[2] + mat[7],
                mat[8] * p[0] + mat[9] * p[1] + mat[10] * p[2] + mat[11],
            )

        # 1. Front view (0, 1, 0): 9-CV circle at y=-5 projected onto y=0 moves
        # every control point by (0, 5, 0) within 1e-12.
        r = 3.0
        cx, cy, cz = 1.5, -5.0, 2.0
        cvs = [
            (cx + r, cy, cz),
            (cx + r, cy, cz + r),
            (cx, cy, cz + r),
            (cx - r, cy, cz + r),
            (cx - r, cy, cz),
            (cx - r, cy, cz - r),
            (cx, cy, cz - r),
            (cx + r, cy, cz - r),
            (cx + r, cy, cz),
        ]
        front_mat = native_project.plane_projection_matrix(
            (0.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 1.0, 0.0)
        )
        for p in cvs:
            q_mat = _apply(front_mat, p)
            q_pt = native_project.project_point_to_plane(
                p, (0.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 1.0, 0.0)
            )
            want = (p[0], p[1] + 5.0, p[2])
            for k in range(3):
                self.assertAlmostEqual(q_mat[k], want[k], places=12)
                self.assertAlmostEqual(q_pt[k], want[k], places=12)

        # 2. Rotated parallel view (3, -4, -5) onto World XY (z=0): matches
        # independent closed-form affine formula within 1e-12.
        vdir = (3.0, -4.0, -5.0)
        rot_mat = native_project.plane_projection_matrix(
            (0.0, 0.0, 0.0), (0.0, 0.0, 1.0), vdir
        )
        for p in ((1.0, 2.0, 5.0), (-3.5, 4.25, 10.0), (0.0, -1.0, -2.5)):
            want = (
                p[0] - (p[2] / vdir[2]) * vdir[0],
                p[1] - (p[2] / vdir[2]) * vdir[1],
                0.0,
            )
            q_mat = _apply(rot_mat, p)
            q_pt = native_project.project_point_to_plane(
                p, (0.0, 0.0, 0.0), (0.0, 0.0, 1.0), vdir
            )
            for k in range(3):
                self.assertAlmostEqual(q_mat[k], want[k], places=12)
                self.assertAlmostEqual(q_pt[k], want[k], places=12)

        # 3. Parallel direction refuses cleanly.
        with self.assertRaisesRegex(ValueError, "lies in the plane"):
            native_project.plane_projection_matrix(
                (0.0, 0.0, 0.0), (0.0, 0.0, 1.0), (1.0, 2.0, 0.0)
            )

    def test_output_layer_current_input_target_and_named(self):
        layers = ("Default", "Curves", "TargetSrf")
        self.assertIsNone(
            native_project.resolve_output_layer("Current", 1, 2, layers)
        )
        self.assertEqual(
            native_project.resolve_output_layer("Input", 1, 2, layers), 1
        )
        self.assertEqual(
            native_project.resolve_output_layer("TargetObject", 1, 2, layers), 2
        )
        with self.assertRaisesRegex(ValueError, "TargetObject"):
            native_project.resolve_output_layer("TargetObject", 1, None, layers)
        # Named layer routing (case-insensitive).
        self.assertEqual(
            native_project.resolve_output_layer("targetsrf", 1, None, layers), 2
        )
        with self.assertRaisesRegex(ValueError, "OutputLayer"):
            native_project.resolve_output_layer("MissingLayer", 1, 2, layers)

    def test_loose_nurbs_ray_projection_and_deviation(self):
        # Planar patch oblique hit: (0, 2, 8) along (1, 0, -1) -> (5, 2, 3).
        plane_args = _planar_patch_z(3.0)
        hits = native_project.project_points_onto_nurbs_surface(
            *plane_args, [(0.0, 2.0, 8.0), (-2.0, 1.0, 6.0)], (1.0, 0.0, -1.0), 1e-2
        )
        self.assertAlmostEqual(hits[0][0], 5.0, places=9)
        self.assertAlmostEqual(hits[0][1], 2.0, places=9)
        self.assertAlmostEqual(hits[0][2], 3.0, places=9)
        self.assertAlmostEqual(hits[1][0], 1.0, places=9)
        self.assertAlmostEqual(hits[1][1], 1.0, places=9)
        self.assertAlmostEqual(hits[1][2], 3.0, places=9)

        # Ray miss refuses explicitly without closest-point fallback.
        with self.assertRaisesRegex(ValueError, "missed the target surface"):
            native_project.project_points_onto_nurbs_surface(
                *plane_args, [(50.0, 0.0, 10.0)], (0.0, 0.0, -1.0), 1e-2
            )

        # Curved parabolic dome: chord between (-4, 0, 3.36) and (4, 0, 3.36)
        # deviates from dome apex (0, 0, 4.0) by ~0.64.
        dome_args = _parabolic_dome()
        dome_hits = native_project.project_points_onto_nurbs_surface(
            *dome_args, [(-4.0, 0.0, 10.0), (4.0, 0.0, 10.0)], (0.0, 0.0, -1.0), 1e-2
        )
        self.assertAlmostEqual(dome_hits[0][2], 3.36, places=6)
        self.assertAlmostEqual(dome_hits[1][2], 3.36, places=6)

        curve_cvs = [
            dome_hits[0][0], dome_hits[0][1], dome_hits[0][2], 1.0,
            dome_hits[1][0], dome_hits[1][1], dome_hits[1][2], 1.0,
        ]
        dev = native_project.measure_loose_deviation(
            1, [0.0, 1.0], curve_cvs, *dome_args, (0.0, 0.0, -1.0), 65
        )
        self.assertGreater(dev, 0.5)
        self.assertLessEqual(dev, 0.641)

    def test_missing_native_library_raises_without_fallback(self):
        saved = os.environ.get("NARWHAL_PURE_CORE")
        try:
            os.environ["NARWHAL_PURE_CORE"] = "/nonexistent/missing_narwhal_pure_core.so"
            native_project._reset_for_tests()
            with self.assertRaisesRegex(RuntimeError, "narwhal_pure_core_project_direction_v2"):
                native_project.resolve_direction("CPlaneZ", (0.0, 0.0, 1.0))
            with self.assertRaisesRegex(RuntimeError, "narwhal_pure_core_project_plane_transform_v1"):
                native_project.plane_projection_matrix((0.0, 0.0, 0.0), (0.0, 0.0, 1.0))
        finally:
            if saved is None:
                os.environ.pop("NARWHAL_PURE_CORE", None)
            else:
                os.environ["NARWHAL_PURE_CORE"] = saved
            native_project._reset_for_tests()

    def test_raw_ffi_short_buffer_and_overlap_guards(self):
        _b = native_project._bindings()
        fn_dir, fn_srf = _b[1], _b[3]
        fn_mat, fn_pt = native_project._plane_pull_bindings()[:2]
        buf = (ctypes.c_double * 3)(0.0, 0.0, 1.0)
        # Overlapping input and output must return ERR_INVALID (-1).
        self.assertEqual(fn_dir(0, buf, 0, None, 1, 0, buf), -1)
        mat_buf = (ctypes.c_double * 16)()
        self.assertEqual(fn_mat(mat_buf, buf, 0, None, mat_buf), -1)
        self.assertEqual(fn_pt(buf, buf, buf, 0, None, buf), -1)

        du, dv, cu, cv, ku, kv, scvs = _planar_patch_z(0.0)
        ku_a = (ctypes.c_double * len(ku))(*ku)
        kv_a = (ctypes.c_double * len(kv))(*kv)
        scvs_a = (ctypes.c_double * len(scvs))(*scvs)
        pts_a = (ctypes.c_double * 3)(1.0, 2.0, 5.0)
        dir_a = (ctypes.c_double * 3)(0.0, 0.0, -1.0)
        short_out = (ctypes.c_double * 2)()
        miss = ctypes.c_size_t(0)
        self.assertEqual(
            fn_srf(
                du, dv, cu, cv, ku_a, len(ku_a), kv_a, len(kv_a),
                scvs_a, len(scvs_a), pts_a, 1, dir_a, 1e-2,
                short_out, 2, ctypes.byref(miss),
            ),
            1,
        )

    def test_plane_projection_and_pull_native_and_host(self):
        # Oblique projection matrix is idempotent (P * P == P) and matches project_point_to_plane.
        m = native_project.plane_projection_matrix(
            (0.0, 0.0, 2.0), (0.0, 0.0, 1.0), (1.0, 0.0, -1.0)
        )
        for i in range(4):
            for j in range(4):
                sq = sum(m[i * 4 + k] * m[k * 4 + j] for k in range(4))
                self.assertAlmostEqual(sq, m[i * 4 + j], places=12)
        pt = native_project.project_point_to_plane(
            (1.0, 5.0, 6.0), (0.0, 0.0, 2.0), (0.0, 0.0, 1.0), (1.0, 0.0, -1.0)
        )
        self.assertAlmostEqual(pt[0], 5.0, places=12)
        self.assertAlmostEqual(pt[1], 5.0, places=12)
        self.assertAlmostEqual(pt[2], 2.0, places=12)
        with self.assertRaisesRegex(ValueError, "lies in the plane"):
            native_project.plane_projection_matrix(
                (0.0, 0.0, 0.0), (0.0, 0.0, 1.0), (1.0, 0.0, 0.0)
            )
        _, _, collapsed = native_project.check_bbox_collapse(
            (0.0, 0.0, 0.0), (0.0, 0.0, 5.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0), 0.01
        )
        self.assertTrue(collapsed)
        self.assertEqual(native_project.pull_foot_ambiguity(5.0, True), 10.0)
        self.assertIsNone(native_project.pull_foot_ambiguity(5.0, False))
        if not _HAVE_RHINO3DM:
            return
        from narwhal3d import project as proj_mod
        circ = r3.Circle(r3.Point3d(0.0, 0.0, 5.0), 4.0).ToNurbsCurve()
        tilted = r3.Plane(r3.Point3d(1.0, 2.0, 0.0), r3.Vector3d(1.0, 1.0, 2.0))
        out = proj_mod.project_curve(circ, tilted)
        self.assertIsInstance(out, r3.NurbsCurve)
        self.assertEqual(out.Degree, 2)
        self.assertTrue(out.IsRational)
        self.assertEqual(len(out.Points), len(circ.Points))
        for i in range(len(circ.Points)):
            p0, p1 = circ.Points[i], out.Points[i]
            exp = proj_mod.project_point((p0.X / p0.W, p0.Y / p0.W, p0.Z / p0.W), tilted)
            self.assertAlmostEqual(p1.W, p0.W, places=12)
            self.assertLess(math.dist((p1.X / p1.W, p1.Y / p1.W, p1.Z / p1.W), exp), 1e-11)
        cyl = r3.Cylinder(r3.Circle(r3.Point3d(0.0, 0.0, 0.0), 5.0), 10.0).ToNurbsSurface()
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            proj_mod.pull_point((0.0, 0.0, 5.0), cyl, tolerance=0.01)
        axis_line = r3.LineCurve(r3.Point3d(0.0, 0.0, 2.0), r3.Point3d(0.0, 0.0, 8.0)).ToNurbsCurve()
        pr = proj_mod.pull_curve(axis_line, cyl, tolerance=0.01)
        self.assertIsNone(pr.curve)
        self.assertIn("ambiguous", pr.warning)


# ---------------------------------------------------------------------------
# Isolated ProjectCmd wiring tests (works identically with or without rhino3dm)
# ---------------------------------------------------------------------------

def _install_isolated_stubs(test_case: unittest.TestCase):
    """Install lightweight rhino3dm + host module stubs for isolated ProjectCmd testing.

    Binds stubs onto BOTH `sys.modules[...]` AND `narwhal3d` package attributes,
    and restores every modified entry in `addCleanup` so Linux CI `PURE_SUITES`
    (where real `rhino3dm` is installed) and Windows (where it is absent) behave
    identically with zero cross-test pollution.
    """
    pkg = sys.modules["narwhal3d"]
    saved_modules = {}
    saved_pkg_attrs = {}

    def _set_mod(full_name: str, mod):
        if full_name not in saved_modules:
            saved_modules[full_name] = sys.modules.get(full_name)
        sys.modules[full_name] = mod
        if full_name.startswith("narwhal3d."):
            attr = full_name.split(".", 1)[1]
            if attr not in saved_pkg_attrs:
                saved_pkg_attrs[attr] = getattr(pkg, attr, _MISSING)
            setattr(pkg, attr, mod)

    _MISSING = object()

    def _cleanup():
        for full_name, old in saved_modules.items():
            if old is None:
                sys.modules.pop(full_name, None)
            else:
                sys.modules[full_name] = old
        for attr, old in saved_pkg_attrs.items():
            if old is _MISSING:
                if hasattr(pkg, attr):
                    delattr(pkg, attr)
            else:
                setattr(pkg, attr, old)

    test_case.addCleanup(_cleanup)

    # Minimal geometric stub classes for isolated command-wiring tests.
    class _Point3d:
        def __init__(self, x, y, z):
            self.X = float(x)
            self.Y = float(y)
            self.Z = float(z)

    class _Point4d:
        def __init__(self, x, y, z, w=1.0):
            self.X = float(x)
            self.Y = float(y)
            self.Z = float(z)
            self.W = float(w)

    class _BBox:
        def __init__(self, mn, mx):
            self.Min = mn
            self.Max = mx

    class _Curve:
        pass

    class _NurbsCurve(_Curve):
        def __init__(self, degree, knots, points):
            self.Degree = int(degree)
            self.Knots = list(knots)
            self.Points = list(points)

        def Duplicate(self):
            return _NurbsCurve(
                self.Degree,
                list(self.Knots),
                [_Point4d(p.X, p.Y, p.Z, p.W) for p in self.Points],
            )

        def ToNurbsCurve(self):
            return self.Duplicate()

        def GetBoundingBox(self):
            xs = [p.X / p.W for p in self.Points]
            ys = [p.Y / p.W for p in self.Points]
            zs = [p.Z / p.W for p in self.Points]
            return _BBox(
                _Point3d(min(xs), min(ys), min(zs)),
                _Point3d(max(xs), max(ys), max(zs)),
            )

    class _Point:
        def __init__(self, loc):
            self.Location = loc

    class _Mesh:
        pass

    class _Surface:
        pass

    class _SrfPoints:
        def __init__(self, cu, cv, cvs_flat):
            self.CountU = cu
            self.CountV = cv
            self._grid = {}
            idx = 0
            for i in range(cu):
                for j in range(cv):
                    x, y, z, w = cvs_flat[idx:idx + 4]
                    self._grid[(i, j)] = _Point4d(x * w, y * w, z * w, w)
                    idx += 4

        def __getitem__(self, key):
            return self._grid[key]

    class _NurbsSurface(_Surface):
        def __init__(self, du, dv, cu, cv, ku, kv, cvs_flat, user_strings=None, loops=None):
            self.OrderU = du + 1
            self.OrderV = dv + 1
            self.KnotsU = list(ku)
            self.KnotsV = list(kv)
            self.Points = _SrfPoints(cu, cv, cvs_flat)
            self._us = dict(user_strings or {})
            if loops is not None:
                self.Loops = list(loops)

        def ToNurbsSurface(self):
            return self

        def GetUserString(self, key):
            return self._us.get(key, "")

    class _BrepLoopType:
        Outer = 1
        Inner = 2

    class _Domain:
        def __init__(self, t0, t1):
            self.T0 = float(t0)
            self.T1 = float(t1)

    class _Edge:
        def __init__(self, nurbs_curve):
            self._nc = nurbs_curve

        def ToNurbsCurve(self):
            return self._nc

    class _Trim:
        def __init__(self, edge_index, is_reversed=False):
            self.EdgeIndex = edge_index
            self.IsReversed = is_reversed

    class _Loop:
        def __init__(self, trims, loop_type=_BrepLoopType.Outer):
            self.Trims = list(trims)
            self.LoopType = loop_type

    class _Brep:
        def __init__(self, faces, edges=None, user_strings=None):
            self.Faces = list(faces)
            self.Edges = list(edges or ())
            self._us = dict(user_strings or {})

        def GetUserString(self, key):
            return self._us.get(key, "")

    class _Extrusion:
        pass

    fake_r3 = types.ModuleType("rhino3dm")
    fake_r3.Point3d = _Point3d
    fake_r3.Point4d = _Point4d
    fake_r3.Curve = _Curve
    fake_r3.NurbsCurve = _NurbsCurve
    fake_r3.Point = _Point
    fake_r3.Mesh = _Mesh
    fake_r3.Surface = _Surface
    fake_r3.NurbsSurface = _NurbsSurface
    fake_r3.Brep = _Brep
    fake_r3.BrepLoopType = _BrepLoopType
    fake_r3.Extrusion = _Extrusion
    fake_r3._Edge = _Edge
    fake_r3._Trim = _Trim
    fake_r3._Loop = _Loop

    fake_kernel = types.ModuleType("narwhal3d.kernel")
    fake_kernel.DOCUMENT_FORM_KEY = "narwhal_document_form"
    fake_kernel.MESH_DERIVED = "mesh_derived"
    fake_kernel.representation_of = lambda g: getattr(g, "_repr_tag", "exact")
    fake_kernel.looks_tessellated = lambda b: bool(getattr(b, "_tessellated", False))

    fake_units = types.ModuleType("narwhal3d.units")
    fake_units.document_tolerance = lambda: 0.01

    fake_nearest = types.ModuleType("narwhal3d.nearest")

    _set_mod("rhino3dm", fake_r3)
    _set_mod("narwhal3d.kernel", fake_kernel)
    _set_mod("narwhal3d.units", fake_units)
    _set_mod("narwhal3d.nearest", fake_nearest)

    # Load real `narwhal3d/project.py` against our stubs.
    spec = importlib.util.spec_from_file_location(
        "narwhal3d.project", ROOT / "narwhal3d" / "project.py"
    )
    proj_mod = importlib.util.module_from_spec(spec)
    _set_mod("narwhal3d.project", proj_mod)
    spec.loader.exec_module(proj_mod)

    return fake_r3, proj_mod


class ProjectLooseSdkBoundaryTests(unittest.TestCase):
    def setUp(self):
        native_project._reset_for_tests()

    def test_project_curve_loose_exact_dome_and_proxy_refusals(self):
        fake_r3, proj_mod = _install_isolated_stubs(self)
        dome = fake_r3.NurbsSurface(*_parabolic_dome())
        line = fake_r3.NurbsCurve(
            1, [0.0, 1.0],
            [fake_r3.Point4d(-4.0, 0.0, 10.0, 1.0), fake_r3.Point4d(4.0, 0.0, 10.0, 1.0)],
        )

        res = proj_mod.project_curve_loose(
            line, dome, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Dome"
        )
        self.assertFalse(res.exact)
        self.assertIn("approximate", res.warning)
        self.assertGreater(res.max_deviation, 0.5)
        self.assertLessEqual(res.max_deviation, 0.641)
        self.assertAlmostEqual(res.curve.Points[0].Z, 3.36, places=6)
        self.assertAlmostEqual(res.curve.Points[1].Z, 3.36, places=6)

        # Single point Loose projection.
        pt = proj_mod.project_point_loose(
            fake_r3.Point3d(0.0, 0.0, 10.0), dome, (0.0, 0.0, -1.0),
            tolerance=0.01, target_name="Dome",
        )
        self.assertAlmostEqual(pt[0], 0.0, places=6)
        self.assertAlmostEqual(pt[1], 0.0, places=6)
        self.assertAlmostEqual(pt[2], 4.0, places=6)

        # Mesh target is refused cleanly.
        with self.assertRaisesRegex(ValueError, "mesh"):
            proj_mod.project_curve_loose(
                line, fake_r3.Mesh(), (0.0, 0.0, -1.0), tolerance=0.01, target_name="MeshTarget"
            )

        # Triangulated proxy target is refused cleanly.
        proxy = fake_r3.NurbsSurface(
            *_planar_patch_z(0.0), user_strings={"narwhal_document_form": "triangulated"}
        )
        with self.assertRaisesRegex(ValueError, "triangulated proxy"):
            proj_mod.project_curve_loose(
                line, proxy, (0.0, 0.0, -1.0), tolerance=0.01, target_name="ProxyTarget"
            )

        # Tessellated Brep proxy is refused cleanly.
        tess_brep = fake_r3.Brep([dome])
        tess_brep._tessellated = True
        with self.assertRaisesRegex(ValueError, "triangulated"):
            proj_mod.project_curve_loose(
                line, tess_brep, (0.0, 0.0, -1.0), tolerance=0.01, target_name="TessBrep"
            )

        # Non-AttributeError from GetUserString must propagate (never silently swallowed).
        bad_us = fake_r3.NurbsSurface(*_planar_patch_z(0.0))
        bad_us.GetUserString = lambda _key: (_ for _ in ()).throw(RuntimeError("user string error"))
        with self.assertRaisesRegex(RuntimeError, "user string error"):
            proj_mod.project_curve_loose(
                line, bad_us, (0.0, 0.0, -1.0), tolerance=0.01, target_name="BadUserString"
            )

        # Failed kernel import must refuse explicitly rather than skipping proxy checks.
        pkg = sys.modules["narwhal3d"]
        saved_kernel_mod = sys.modules.get("narwhal3d.kernel")
        saved_kernel_attr = getattr(pkg, "kernel", None)
        try:
            sys.modules["narwhal3d.kernel"] = None
            if hasattr(pkg, "kernel"):
                delattr(pkg, "kernel")
            with self.assertRaises(ImportError):
                proj_mod.project_curve_loose(
                    line, proxy, (0.0, 0.0, -1.0), tolerance=0.01, target_name="ProxyNoKernel"
                )
        finally:
            sys.modules["narwhal3d.kernel"] = saved_kernel_mod
            if saved_kernel_attr is not None:
                setattr(pkg, "kernel", saved_kernel_attr)

    def test_project_curve_loose_multiface_box_picks_nearest_face(self):
        """Box (0,0,0)-(10,10,4) with bottom face listed first: circle at z=20
        projected along -Z must land on the top face (z=4), NOT bottom (z=0)."""
        fake_r3, proj_mod = _install_isolated_stubs(self)

        def _rect_face(p00, p01, p10, p11):
            cvs = [
                *p00, 1.0, *p01, 1.0,
                *p10, 1.0, *p11, 1.0,
            ]
            return fake_r3.NurbsSurface(1, 1, 2, 2, [0.0, 1.0], [0.0, 1.0], cvs)

        # Put bottom face (z=0) BEFORE top face (z=4) to expose any first-face bug.
        bottom = _rect_face((0, 0, 0), (0, 10, 0), (10, 0, 0), (10, 10, 0))
        side_y0 = _rect_face((0, 0, 0), (0, 0, 4), (10, 0, 0), (10, 0, 4))
        side_x10 = _rect_face((10, 0, 0), (10, 0, 4), (10, 10, 0), (10, 10, 4))
        side_y10 = _rect_face((10, 10, 0), (10, 10, 4), (0, 10, 0), (0, 10, 4))
        side_x0 = _rect_face((0, 10, 0), (0, 10, 4), (0, 0, 0), (0, 0, 4))
        top = _rect_face((0, 0, 4), (0, 10, 4), (10, 0, 4), (10, 10, 4))
        box = fake_r3.Brep([bottom, side_y0, side_x10, side_y10, side_x0, top])

        # Rational NURBS circle of radius 2 centered at (5, 5, 20).
        w = math.sqrt(0.5)
        cx, cy, cz, r = 5.0, 5.0, 20.0, 2.0
        raw_pts = [
            (cx + r, cy, cz, 1.0),
            (cx + r, cy + r, cz, w),
            (cx, cy + r, cz, 1.0),
            (cx - r, cy + r, cz, w),
            (cx - r, cy, cz, 1.0),
            (cx - r, cy - r, cz, w),
            (cx, cy - r, cz, 1.0),
            (cx + r, cy - r, cz, w),
            (cx + r, cy, cz, 1.0),
        ]
        circle = fake_r3.NurbsCurve(
            2,
            [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
            [fake_r3.Point4d(x * pw, y * pw, z * pw, pw) for x, y, z, pw in raw_pts],
        )

        res = proj_mod.project_curve_loose(
            circle, box, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Box"
        )
        for i, p in enumerate(res.curve.Points):
            z_val = p.Z / p.W
            self.assertAlmostEqual(
                z_val, 4.0, places=5,
                msg=f"control point {i} landed on z={z_val} instead of top face z=4.0",
            )
        self.assertLessEqual(res.max_deviation, 1e-6)

        pt = proj_mod.project_point_loose(
            fake_r3.Point3d(5.0, 5.0, 20.0), box, (0.0, 0.0, -1.0),
            tolerance=0.01, target_name="Box",
        )
        self.assertAlmostEqual(pt[2], 4.0, places=5)

    def test_project_loose_honours_trimmed_disc_and_refuses_outside_trim(self):
        """Exact NURBS trim classification on r=3 and r=100 discs, r=3 circular
        hole (r=2.997 and r=2.999 refused), and clear control-point refusal for
        a circle r=0.39 at (2.6, 0) whose curve is inside r=3 but CV is at ~3.015."""
        fake_r3, proj_mod = _install_isolated_stubs(self)

        def _make_circle_curve(cx, cy, cz, r):
            w = math.sqrt(0.5)
            raw_pts = [
                (cx + r, cy, cz, 1.0),
                (cx + r, cy + r, cz, w),
                (cx, cy + r, cz, 1.0),
                (cx - r, cy + r, cz, w),
                (cx - r, cy, cz, 1.0),
                (cx - r, cy - r, cz, w),
                (cx, cy - r, cz, 1.0),
                (cx + r, cy - r, cz, w),
                (cx + r, cy, cz, 1.0),
            ]
            return fake_r3.NurbsCurve(
                2,
                [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
                [fake_r3.Point4d(x * pw, y * pw, z * pw, pw) for x, y, z, pw in raw_pts],
            )

        def _make_line_curve(p0, p1):
            return fake_r3.NurbsCurve(
                1,
                [0.0, 1.0],
                [fake_r3.Point4d(*p0, 1.0), fake_r3.Point4d(*p1, 1.0)],
            )

        def _make_disc_brep(radius):
            r = float(radius)
            cvs = [
                -r, -r, 0.0, 1.0, -r, r, 0.0, 1.0,
                r, -r, 0.0, 1.0, r, r, 0.0, 1.0,
            ]
            disc_edge = fake_r3._Edge(_make_circle_curve(0.0, 0.0, 0.0, r))
            outer_loop = fake_r3._Loop([fake_r3._Trim(0, False)], fake_r3.BrepLoopType.Outer)
            face = fake_r3.NurbsSurface(
                1, 1, 2, 2, [0.0, 1.0], [0.0, 1.0], cvs, loops=[outer_loop]
            )
            return fake_r3.Brep([face], edges=[disc_edge])

        disc = _make_disc_brep(3.0)
        theta = math.pi / 64.0

        # Point 1e-3 inside r=3 disc at mid-chord angle (r=2.999) MUST be accepted.
        hit_r3 = proj_mod.project_point_loose(
            fake_r3.Point3d(2.999 * math.cos(theta), 2.999 * math.sin(theta), 10.0),
            disc, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Disc",
        )
        self.assertAlmostEqual(hit_r3[2], 0.0, places=5)
        self.assertAlmostEqual(math.hypot(hit_r3[0], hit_r3[1]), 2.999, places=5)

        # Point 0.05 inside r=100 disc at mid-chord angle (r=99.95) MUST be accepted.
        disc100 = _make_disc_brep(100.0)
        hit_r100 = proj_mod.project_point_loose(
            fake_r3.Point3d(99.95 * math.cos(theta), 99.95 * math.sin(theta), 10.0),
            disc100, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Disc100",
        )
        self.assertAlmostEqual(hit_r100[2], 0.0, places=5)
        self.assertAlmostEqual(math.hypot(hit_r100[0], hit_r100[1]), 99.95, places=5)

        # Circle r=0.39 at (2.6, 0): curve reaches r=2.99 (inside), but corner CV
        # sits at (2.99, 0.39) -> r~3.015 (outside). Message must clearly explain
        # that a control point fell outside target face trim.
        cv_outside_circle = _make_circle_curve(2.6, 0.0, 10.0, 0.39)
        with self.assertRaisesRegex(
            ValueError,
            r"control point \d+ fell outside target face trim.*Loose projects NURBS control points",
        ):
            proj_mod.project_curve_loose(
                cv_outside_circle, disc, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Disc"
            )

        outside_circle = _make_circle_curve(2.7, 2.7, 10.0, 0.15)
        with self.assertRaisesRegex(ValueError, "fell outside target face trim"):
            proj_mod.project_curve_loose(
                outside_circle, disc, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Disc"
            )

        with self.assertRaisesRegex(ValueError, "fell outside target face trim"):
            proj_mod.project_point_loose(
                fake_r3.Point3d(2.7, 2.7, 10.0), disc, (0.0, 0.0, -1.0),
                tolerance=0.01, target_name="Disc",
            )

        inside_circle = _make_circle_curve(0.5, 0.5, 10.0, 0.5)
        res = proj_mod.project_curve_loose(
            inside_circle, disc, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Disc"
        )
        for p in res.curve.Points:
            x, y, z = p.X / p.W, p.Y / p.W, p.Z / p.W
            self.assertAlmostEqual(z, 0.0, places=5)
            self.assertLess(math.hypot(x, y), 3.0)

        # Face with outer square [-5, 5]^2 and circular hole r=3:
        # points at r=2.997 and r=2.999 inside the hole MUST be refused!
        sq_cvs = [
            -5.0, -5.0, 0.0, 1.0, -5.0, 5.0, 0.0, 1.0,
            5.0, -5.0, 0.0, 1.0, 5.0, 5.0, 0.0, 1.0,
        ]
        hole_edges = [
            fake_r3._Edge(_make_line_curve((-5.0, -5.0, 0.0), (5.0, -5.0, 0.0))),
            fake_r3._Edge(_make_line_curve((5.0, -5.0, 0.0), (5.0, 5.0, 0.0))),
            fake_r3._Edge(_make_line_curve((5.0, 5.0, 0.0), (-5.0, 5.0, 0.0))),
            fake_r3._Edge(_make_line_curve((-5.0, 5.0, 0.0), (-5.0, -5.0, 0.0))),
            fake_r3._Edge(_make_circle_curve(0.0, 0.0, 0.0, 3.0)),
        ]
        outer_sq = fake_r3._Loop(
            [fake_r3._Trim(i, False) for i in range(4)], fake_r3.BrepLoopType.Outer
        )
        inner_hole = fake_r3._Loop([fake_r3._Trim(4, True)], fake_r3.BrepLoopType.Inner)
        holed_face = fake_r3.NurbsSurface(
            1, 1, 2, 2, [0.0, 1.0], [0.0, 1.0], sq_cvs, loops=[outer_sq, inner_hole]
        )
        holed_brep = fake_r3.Brep([holed_face], edges=hole_edges)

        for r_hole in (2.997, 2.999):
            with self.assertRaisesRegex(ValueError, "fell outside target face trim"):
                proj_mod.project_point_loose(
                    fake_r3.Point3d(r_hole * math.cos(theta), r_hole * math.sin(theta), 10.0),
                    holed_brep, (0.0, 0.0, -1.0), tolerance=0.01, target_name="HoledFace",
                )
        hit_outside_hole = proj_mod.project_point_loose(
            fake_r3.Point3d(3.01 * math.cos(theta), 3.01 * math.sin(theta), 10.0),
            holed_brep, (0.0, 0.0, -1.0), tolerance=0.01, target_name="HoledFace",
        )
        self.assertAlmostEqual(hit_outside_hole[2], 0.0, places=5)

    def test_project_cmd_layer_names_and_loose_off_at_step_one(self):
        """Regression tests for B1 (Loose=No at step 1) and B2 (_layer_names on dicts).

        Compiles the real `ProjectCmd` class AST from `narwhal3d/commands.py` so
        the exact production methods run on both Windows (no rhino3dm) and Linux CI.
        """
        src = (ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8")
        tree = ast.parse(src, filename=str(ROOT / "narwhal3d" / "commands.py"))
        cls_node = next(
            node for node in tree.body
            if isinstance(node, ast.ClassDef) and node.name == "ProjectCmd"
        )
        mod_ast = ast.Module(body=[cls_node], type_ignores=[])
        ast.fix_missing_locations(mod_ast)

        executed = []

        class _BaseCommand:
            def __init__(self):
                self.steps = list(type(self).steps)
                self.step_index = 0
                self.args = []
                self.opt = {"Direction": "CPlaneZ", "Loose": False, "DeleteInput": False, "OutputLayer": "Current"}

            def begin(self, ctx):
                return (None, False)

        fake_opts = types.SimpleNamespace(
            ENUM="enum",
            TOGGLE="toggle",
            Option=lambda *a, **kw: types.SimpleNamespace(name=a[0]),
        )
        ns = {
            "Command": _BaseCommand,
            "OBJECTS": "objects",
            "opts": fake_opts,
            "NarwhalContext": object,
            "native_project": native_project,
        }
        exec(compile(mod_ast, str(ROOT / "narwhal3d" / "commands.py"), "exec"), ns)
        ProjectCmd = ns["ProjectCmd"]

        # B2: NarwhalModel.layers() returns dicts ({'index': i, 'name': ...}), not Layer objects.
        dict_ctx = types.SimpleNamespace(
            model=types.SimpleNamespace(
                layers=lambda: [
                    {"index": 0, "name": "Default", "visible": True},
                    {"index": 1, "name": "Curves", "visible": True},
                    {"index": 2, "name": "Surfaces", "visible": True},
                ]
            )
        )
        names = ProjectCmd._layer_names(dict_ctx)
        self.assertEqual(names, ("Default", "Curves", "Surfaces"))
        self.assertEqual(
            native_project.resolve_output_layer("surfaces", layer_names=names), 2
        )

        # B1: Loose=Yes -> pick Object (step_index=1) -> Loose=No must NOT leave
        # step_index >= len(steps) or raise IndexError; it executes immediately.
        cmd = ProjectCmd()
        cmd.execute = lambda ctx: (executed.append(list(cmd.args)) or "Projected CurveA", True)
        loose_opt = types.SimpleNamespace(name="Loose")

        cmd.opt["Loose"] = True
        self.assertIsNone(cmd.on_option_set(loose_opt, True, dict_ctx))
        self.assertEqual(len(cmd.steps), 2)

        # Simulate step 0 answered ("CurveA") -> step_index advances to 1.
        cmd.args.append("CurveA")
        cmd.step_index = 1

        # Now toggle Loose=No at step 1: steps shrinks to 1, and execute runs cleanly.
        cmd.opt["Loose"] = False
        res = cmd.on_option_set(loose_opt, False, dict_ctx)
        self.assertEqual(len(cmd.steps), 1)
        self.assertEqual(res, ("Projected CurveA", True))
        self.assertEqual(executed, [["CurveA"]])

        # Defensive case: step_index >= len(steps) with empty args clamps step_index.
        cmd2 = ProjectCmd()
        cmd2.opt["Loose"] = True
        cmd2.on_option_set(loose_opt, True, dict_ctx)
        cmd2.step_index = 1
        cmd2.opt["Loose"] = False
        res2 = cmd2.on_option_set(loose_opt, False, dict_ctx)
        self.assertIsNone(res2)
        self.assertEqual(cmd2.step_index, 0)
        self.assertLess(cmd2.step_index, len(cmd2.steps))

    def test_direction_view_front_circle_rotated_perspective_and_sticky(self):
        """#483: Direction=View Front circle, rotated parallel view, perspective
        refusal, exact NURBS preservation, and session stickiness via real
        `ProjectCmd` + `narwhal3d.project` + Rust `native_project` DLL."""
        from narwhal3d import options as real_opts

        class _StubPoint3d:
            def __init__(self, x, y, z):
                self.X, self.Y, self.Z = float(x), float(y), float(z)

        class _StubPoint4d:
            def __init__(self, x, y, z, w):
                self.X, self.Y, self.Z, self.W = float(x), float(y), float(z), float(w)

        class _StubPoint:
            def __init__(self, loc):
                self.Location = loc

        class _StubBBox:
            def __init__(self, mn, mx):
                self.Min = mn
                self.Max = mx

        class _StubTransform:
            def __init__(self):
                for i in range(4):
                    for j in range(4):
                        setattr(self, f"M{i}{j}", 1.0 if i == j else 0.0)

            @classmethod
            def Identity(cls):
                return cls()

        class _StubCurve:
            pass

        class _StubNurbsCurve(_StubCurve):
            def __init__(self, degree, knots, pts4d):
                self.Degree = degree
                self.Knots = list(knots)
                self.Points = [_StubPoint4d(p.X, p.Y, p.Z, p.W) for p in pts4d]

            def Duplicate(self):
                return _StubNurbsCurve(self.Degree, self.Knots, self.Points)

            def ToNurbsCurve(self):
                return self.Duplicate()

            def GetBoundingBox(self):
                xs = [p.X / p.W for p in self.Points]
                ys = [p.Y / p.W for p in self.Points]
                zs = [p.Z / p.W for p in self.Points]
                return _StubBBox(
                    _StubPoint3d(min(xs), min(ys), min(zs)),
                    _StubPoint3d(max(xs), max(ys), max(zs)),
                )

            def Transform(self, xf):
                # Apply affine 4x4 transform to each rational control point (wx, wy, wz, w)
                # without touching knots or weights (exact openNURBS behaviour).
                new_pts = []
                for p in self.Points:
                    w = p.W
                    x, y, z = p.X / w, p.Y / w, p.Z / w
                    nx = xf.M00 * x + xf.M01 * y + xf.M02 * z + xf.M03
                    ny = xf.M10 * x + xf.M11 * y + xf.M12 * z + xf.M13
                    nz = xf.M20 * x + xf.M21 * y + xf.M22 * z + xf.M23
                    new_pts.append(_StubPoint4d(nx * w, ny * w, nz * w, w))
                self.Points = new_pts
                return True

        fake_r3 = types.SimpleNamespace(
            Curve=_StubCurve,
            NurbsCurve=_StubNurbsCurve,
            Point=_StubPoint,
            Point3d=_StubPoint3d,
            Point4d=_StubPoint4d,
            Transform=_StubTransform,
            Mesh=type("Mesh", (), {}),
            Surface=type("Surface", (), {}),
            NurbsSurface=type("NurbsSurface", (), {}),
            Brep=type("Brep", (), {}),
            Extrusion=type("Extrusion", (), {}),
        )
        fake_units = types.SimpleNamespace(document_tolerance=lambda: 0.01)
        fake_nearest = types.SimpleNamespace()
        _install_isolated_stubs(self)
        pkg = sys.modules["narwhal3d"]
        sys.modules["rhino3dm"] = fake_r3
        sys.modules["narwhal3d.units"] = fake_units
        sys.modules["narwhal3d.nearest"] = fake_nearest
        pkg.units = fake_units
        pkg.nearest = fake_nearest

        spec = importlib.util.spec_from_file_location(
            "narwhal3d.project", str(ROOT / "narwhal3d" / "project.py")
        )
        proj_mod = importlib.util.module_from_spec(spec)
        sys.modules["narwhal3d.project"] = proj_mod
        pkg.project = proj_mod
        spec.loader.exec_module(proj_mod)
        # The real `bridge.transform_geometry` keeps masters/recipes coherent; these
        # stub curves carry neither, so apply the exact affine map directly.
        proj_mod._apply_bridge_transform = lambda g, xf: (g.Transform(xf), g)[1]

        # Compile real ProjectCmd AST from narwhal3d/commands.py.
        src = (ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8")
        tree = ast.parse(src, filename=str(ROOT / "narwhal3d" / "commands.py"))
        cls_node = next(
            node for node in tree.body
            if isinstance(node, ast.ClassDef) and node.name == "ProjectCmd"
        )
        mod_ast = ast.Module(body=[cls_node], type_ignores=[])
        ast.fix_missing_locations(mod_ast)

        class _BaseCommand:
            def __init__(self):
                self.steps = list(type(self).steps)
                self.step_index = 0
                self.args = []
                self.opt = real_opts.defaults(self.options)

            def begin(self, ctx):
                return (None, False)

            def _active_cplane(self, ctx):
                return ctx.active_cplane()

            def _active_view_direction(self, ctx):
                return ctx.active_view_direction()

            def _active_view_is_perspective(self, ctx):
                getter = getattr(ctx, "active_view_is_perspective", None)
                if not callable(getter):
                    return False
                res = getter()
                return None if res is None else bool(res)

        ns = {
            "Command": _BaseCommand,
            "OBJECTS": "objects",
            "opts": real_opts,
            "NarwhalContext": object,
            "native_project": native_project,
            "project": proj_mod,
            "r3": fake_r3,
            "bridge": types.SimpleNamespace(make_point=lambda xyz: _StubPoint(_StubPoint3d(*xyz))),
            "_layer_index_of": lambda ctx, name: 0,
            "_document_tolerance": lambda ctx: 0.01,
            "_keeping_last_created": lambda ctx, fn: fn(),
            "_remove_object_from_scene": lambda disp: None,
        }
        exec(compile(mod_ast, str(ROOT / "narwhal3d" / "commands.py"), "exec"), ns)
        ProjectCmd = ns["ProjectCmd"]

        def _make_circle_xz(cx, cy, cz, r):
            w = math.sqrt(0.5)
            raw = [
                (cx + r, cy, cz, 1.0),
                (cx + r, cy, cz + r, w),
                (cx, cy, cz + r, 1.0),
                (cx - r, cy, cz + r, w),
                (cx - r, cy, cz, 1.0),
                (cx - r, cy, cz - r, w),
                (cx, cy, cz - r, 1.0),
                (cx + r, cy, cz - r, w),
                (cx + r, cy, cz, 1.0),
            ]
            knots = [0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0]
            return _StubNurbsCurve(2, knots, [_StubPoint4d(x * wt, y * wt, z * wt, wt) for x, y, z, wt in raw])

        def _make_circle_xy(cx, cy, cz, r):
            w = math.sqrt(0.5)
            raw = [
                (cx + r, cy, cz, 1.0),
                (cx + r, cy + r, cz, w),
                (cx, cy + r, cz, 1.0),
                (cx - r, cy + r, cz, w),
                (cx - r, cy, cz, 1.0),
                (cx - r, cy - r, cz, w),
                (cx, cy - r, cz, 1.0),
                (cx + r, cy - r, cz, w),
                (cx + r, cy, cz, 1.0),
            ]
            knots = [0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0]
            return _StubNurbsCurve(2, knots, [_StubPoint4d(x * wt, y * wt, z * wt, wt) for x, y, z, wt in raw])

        def _make_ctx(origin, normal, view_dir, is_perspective=False, geoms=None):
            geoms = dict(geoms or {})
            added = []
            undo_events = []

            class _Model:
                def object_id_by_name(self, name):
                    return name if name in geoms else None

                def snapshot(self):
                    return {}

                def rollback_scope(self):
                    return types.SimpleNamespace(release=lambda: None)

                def layers(self):
                    return [{"index": 0, "name": "Default"}]

            class _Ctx:
                def __init__(self):
                    self.model = _Model()
                    self.added = added
                    self.undo = types.SimpleNamespace(
                        recording=False, _open=None, abandon=lambda: None
                    )
                    self.undo_events = undo_events
                    self.counters = {}

                def active_cplane(self):
                    return types.SimpleNamespace(origin=origin, normal=normal, zaxis=normal)

                def active_view_direction(self):
                    return view_dir

                def active_view_is_perspective(self):
                    return is_perspective

                def selected_objects(self):
                    return []

                def geom_by_name(self, name):
                    return geoms.get(name)

                def object_by_name(self, name):
                    return types.SimpleNamespace(name=name) if name in geoms else None

                def begin_undo(self, name):
                    undo_events.append(("begin", name))

                def end_undo(self):
                    undo_events.append(("end",))

                def note_change(self, name=None):
                    undo_events.append(("note", name))

                def add_geometry(self, geom, base_name, layer_index=None):
                    disp = f"{base_name}{len(added) + 1}"
                    added.append((geom, base_name, layer_index, disp))
                    return disp, disp

            return _Ctx()

        ProjectCmd._sticky_direction = "CPlaneZ"
        try:
            # 1. Front view (direction (0, 1, 0)): circle at y=-5 projected onto
            # plane y=0 -> identical circle at y=0, every CV shifts by (0, 5, 0)
            # within 1e-12, knots & weights untouched.
            circ_front = _make_circle_xz(1.5, -5.0, 2.0, 3.0)
            ctx_front = _make_ctx(
                origin=(0.0, 0.0, 0.0),
                normal=(0.0, 1.0, 0.0),
                view_dir=(0.0, 1.0, 0.0),
                geoms={"FrontCircle": circ_front},
            )
            cmd_f = ProjectCmd()
            cmd_f.opt["Direction"] = "View"
            cmd_f.args = ["FrontCircle"]
            msg_f, done_f = cmd_f.execute(ctx_front)
            self.assertTrue(done_f, msg_f)
            self.assertEqual(len(ctx_front.added), 1)
            out_front = ctx_front.added[0][0]
            self.assertIsInstance(out_front, _StubNurbsCurve)
            self.assertEqual(out_front.Degree, circ_front.Degree)
            self.assertEqual(out_front.Knots, circ_front.Knots)
            for p_in, p_out in zip(circ_front.Points, out_front.Points):
                self.assertEqual(p_out.W, p_in.W)
                self.assertAlmostEqual(p_out.X / p_out.W, p_in.X / p_in.W, places=12)
                self.assertAlmostEqual(p_out.Y / p_out.W, p_in.Y / p_in.W + 5.0, places=12)
                self.assertAlmostEqual(p_out.Z / p_out.W, p_in.Z / p_in.W, places=12)

            # Session persistence: both a new ProjectCmd and a copied prototype
            # running begin() pick up Direction=View.
            self.assertEqual(ProjectCmd().opt["Direction"], "View")
            proto_copy = ProjectCmd()
            proto_copy.opt["Direction"] = "CPlaneZ"
            proto_copy.begin(ctx_front)
            self.assertEqual(proto_copy.opt["Direction"], "View")

            # 2. Rotated parallel view (3, -4, -5) onto World XY (z=0):
            # matches independent affine projection within 1e-12 and preserves
            # exact NURBS structure (knots & weights).
            vdir = (3.0, -4.0, -5.0)
            circ_rot = _make_circle_xy(1.0, 2.0, 5.0, 2.0)
            ctx_rot = _make_ctx(
                origin=(0.0, 0.0, 0.0),
                normal=(0.0, 0.0, 1.0),
                view_dir=vdir,
                geoms={"RotCircle": circ_rot},
            )
            cmd_r = ProjectCmd()  # inherits sticky Direction="View"
            self.assertEqual(cmd_r.opt["Direction"], "View")
            cmd_r.args = ["RotCircle"]
            msg_r, done_r = cmd_r.execute(ctx_rot)
            self.assertTrue(done_r, msg_r)
            self.assertEqual(len(ctx_rot.added), 1)
            out_rot = ctx_rot.added[0][0]
            self.assertEqual(out_rot.Degree, circ_rot.Degree)
            self.assertEqual(out_rot.Knots, circ_rot.Knots)
            for p_in, p_out in zip(circ_rot.Points, out_rot.Points):
                self.assertEqual(p_out.W, p_in.W)
                xi, yi, zi = p_in.X / p_in.W, p_in.Y / p_in.W, p_in.Z / p_in.W
                want_x = xi - (zi / vdir[2]) * vdir[0]
                want_y = yi - (zi / vdir[2]) * vdir[1]
                self.assertAlmostEqual(p_out.X / p_out.W, want_x, places=12)
                self.assertAlmostEqual(p_out.Y / p_out.W, want_y, places=12)
                self.assertAlmostEqual(p_out.Z / p_out.W, 0.0, places=12)

            # 3. Perspective view refuses Direction=View explicitly by name
            # with no document change and no undo.
            ctx_persp = _make_ctx(
                origin=(0.0, 0.0, 0.0),
                normal=(0.0, 0.0, 1.0),
                view_dir=(1.0, -1.0, -1.0),
                is_perspective=True,
                geoms={"RotCircle": circ_rot},
            )
            cmd_p = ProjectCmd()
            cmd_p.opt["Direction"] = "View"
            cmd_p.args = ["RotCircle"]
            msg_p, done_p = cmd_p.execute(ctx_persp)
            self.assertTrue(done_p)
            self.assertIn("perspective", msg_p.lower())
            self.assertIn("not implemented yet", msg_p)
            self.assertEqual(ctx_persp.added, [])
            self.assertEqual(ctx_persp.undo_events, [])

            # Direction=CPlaneZ still succeeds in perspective and resets sticky.
            cmd_pc = ProjectCmd()
            cmd_pc.opt["Direction"] = "CPlaneZ"
            cmd_pc.args = ["RotCircle"]
            msg_pc, done_pc = cmd_pc.execute(ctx_persp)
            self.assertTrue(done_pc, msg_pc)
            self.assertEqual(len(ctx_persp.added), 1)
            self.assertEqual(ProjectCmd().opt["Direction"], "CPlaneZ")
        finally:
            ProjectCmd._sticky_direction = "CPlaneZ"

    def test_dupedge_dupborder_output_layer_sticky_and_missing_dll(self):
        """#453: DupEdge/DupBorder OutputLayer=Current/Input via Rust DLL, stickiness,
        trimmed-plane border routing, unimplemented-option refusal, and missing-DLL refusal.

        Compiles the real `_selected_surface_edges`, `_DupEdgesBase`, `DupEdgeCmd`,
        and `DupBorderCmd` AST from `narwhal3d/commands.py` against the real Rust
        `native_project` and `options` adapters so exact production code runs on
        Windows (no rhino3dm) and Linux CI alike.
        """
        from narwhal3d import options as real_opts

        src = (ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8")
        tree = ast.parse(src, filename=str(ROOT / "narwhal3d" / "commands.py"))
        wanted = {"_selected_surface_edges", "_DupEdgesBase", "DupEdgeCmd", "DupBorderCmd"}
        nodes = [
            node for node in tree.body
            if isinstance(node, (ast.FunctionDef, ast.ClassDef)) and node.name in wanted
        ]
        self.assertEqual({n.name for n in nodes}, wanted)
        mod_ast = ast.Module(body=nodes, type_ignores=[])
        ast.fix_missing_locations(mod_ast)

        class _SubObjectError(Exception):
            pass

        class _BaseCommand:
            def __init__(self):
                self.steps = list(type(self).steps)
                self.step_index = 0
                self.args = []
                self.opt = real_opts.defaults(self.options)
                self.pending_option = None

            def on_option_set(self, option, value, ctx):
                return None

            def feed_option(self, text, ctx):
                m = real_opts.match(text, self.options, self.opt)
                if m.status == real_opts.SET:
                    self.opt[m.option.name] = m.value
                    res = self.on_option_set(m.option, m.value, ctx)
                    if res is not None:
                        return res
                    return f"{m.option.name}={m.value}", False
                if m.status == real_opts.INVALID:
                    return m.message, False
                if m.status == real_opts.NEEDS_VALUE:
                    self.pending_option = m.option
                    return real_opts.value_prompt(m.option), False
                return f"unexpected:{m.status}", False

        # Solid on layer B (2): 2 open edges + 1 closed edge; TrimmedPlane on layer B (2): 1 closed rim.
        geoms = {
            "SolidB": {
                "layer": 2,
                "edges": [
                    (1, types.SimpleNamespace(IsClosed=False, tag="open1")),
                    (2, types.SimpleNamespace(IsClosed=False, tag="open2")),
                    (3, types.SimpleNamespace(IsClosed=True, tag="closed1")),
                ],
            },
            "TrimmedPlaneB": {
                "layer": 2,
                "edges": [
                    (1, types.SimpleNamespace(IsClosed=True, tag="trimmed_rim")),
                ],
            },
            "TrimmedPlaneC": {
                "layer": 3,
                "edges": [
                    (1, types.SimpleNamespace(IsClosed=True, tag="trimmed_rim_c")),
                    (2, types.SimpleNamespace(IsClosed=False, tag="open_c")),
                ],
            },
        }

        fake_bridge = types.SimpleNamespace(
            SubObjectError=_SubObjectError,
            subobject_parts=lambda g: {"edges": [(eid, ()) for eid, _c in g["edges"]]},
            extract_subobject=lambda g, kind, eid: next(c for i, c in g["edges"] if i == eid),
        )

        class _Ctx:
            def __init__(self, selected, current_layer=1):
                self.current_layer = current_layer
                self._selected = [types.SimpleNamespace(name=n) for n in selected]
                self.added = []
                self.changes = []

            def selected_objects(self):
                return list(self._selected)

            def geom_by_name(self, name):
                return geoms.get(name)

            def note_change(self, label=None):
                self.changes.append(label)

            def add_geometry(self, geom, base_name, layer_index=None):
                actual = self.current_layer if layer_index is None else layer_index
                self.added.append((geom, base_name, layer_index, actual))
                return len(self.added), f"{base_name}{len(self.added)}"

        ns = {
            "Command": _BaseCommand,
            "OBJECTS_MULTI": "objects_multi",
            "opts": real_opts,
            "NarwhalContext": object,
            "native_project": native_project,
            "bridge": fake_bridge,
            "_selection_names": lambda ctx: {o.name.lower(): o.name for o in ctx.selected_objects()},
            "_layer_index_of": lambda ctx, nm: geoms[nm]["layer"],
        }
        exec(compile(mod_ast, str(ROOT / "narwhal3d" / "commands.py"), "exec"), ns)
        _DupEdgesBase = ns["_DupEdgesBase"]
        DupEdgeCmd = ns["DupEdgeCmd"]
        DupBorderCmd = ns["DupBorderCmd"]

        _DupEdgesBase._sticky_output_layer.clear()
        try:
            # 1. DupEdge default OutputLayer=Current (#196) -> layer A (1).
            calls_before = native_project._native_calls
            ctx = _Ctx(["SolidB"], current_layer=1)
            cmd = DupEdgeCmd()
            self.assertEqual(cmd.opt["OutputLayer"], "Current")
            msg, done = cmd.execute(ctx)
            self.assertTrue(done)
            self.assertIn("3 curve(s)", msg)
            self.assertEqual(len(ctx.added), 3)
            self.assertTrue(all(raw is None and actual == 1 for _, _, raw, actual in ctx.added))
            self.assertEqual(native_project._native_calls, calls_before + 3)

            # 2. DupEdge OutputLayer=Input -> layer B (2), sticky on next instance.
            ctx_in = _Ctx(["SolidB"], current_layer=1)
            cmd_in = DupEdgeCmd()
            opt_msg, opt_done = cmd_in.feed_option("OutputLayer=Input", ctx_in)
            self.assertFalse(opt_done)
            self.assertEqual(opt_msg, "OutputLayer=Input")
            msg_in, done_in = cmd_in.execute(ctx_in)
            self.assertTrue(done_in)
            self.assertIn("3 curve(s)", msg_in)
            self.assertTrue(all(raw == 2 and actual == 2 for _, _, raw, actual in ctx_in.added))

            # Fresh DupEdgeCmd inherits sticky OutputLayer=Input.
            ctx_sticky = _Ctx(["SolidB"], current_layer=1)
            cmd_sticky = DupEdgeCmd()
            self.assertEqual(cmd_sticky.opt["OutputLayer"], "Input")
            cmd_sticky.execute(ctx_sticky)
            self.assertTrue(all(actual == 2 for _, _, _, actual in ctx_sticky.added))

            # Switching back to OutputLayer=Current restores layer A (1) and sticks.
            ctx_back = _Ctx(["SolidB"], current_layer=1)
            cmd_back = DupEdgeCmd()
            cmd_back.feed_option("OutputLayer=Current", ctx_back)
            cmd_back.execute(ctx_back)
            self.assertTrue(all(raw is None and actual == 1 for _, _, raw, actual in ctx_back.added))
            self.assertEqual(DupEdgeCmd().opt["OutputLayer"], "Current")

            # 3. DupBorder on trimmed plane (layer B=2): default Current -> layer A (1),
            #    OutputLayer=Input -> layer B (2), sticky across instances.
            ctx_b_cur = _Ctx(["TrimmedPlaneB"], current_layer=1)
            b_cur = DupBorderCmd()
            self.assertEqual(b_cur.opt["OutputLayer"], "Current")
            msg_b, done_b = b_cur.execute(ctx_b_cur)
            self.assertTrue(done_b)
            self.assertIn("1 curve(s)", msg_b)
            self.assertEqual([(g.tag, raw, actual) for g, _, raw, actual in ctx_b_cur.added],
                             [("trimmed_rim", None, 1)])

            ctx_b_in = _Ctx(["TrimmedPlaneB"], current_layer=1)
            b_in = DupBorderCmd()
            b_in.feed_option("OutputLayer=Input", ctx_b_in)
            msg_bi, done_bi = b_in.execute(ctx_b_in)
            self.assertTrue(done_bi)
            self.assertIn("1 curve(s)", msg_bi)
            self.assertEqual([(g.tag, raw, actual) for g, _, raw, actual in ctx_b_in.added],
                             [("trimmed_rim", 2, 2)])
            self.assertEqual(DupBorderCmd().opt["OutputLayer"], "Input")

            # 3b. Multi-object OutputLayer=Input: two surfaces on distinct layers (2 and 3)
            #     in one DupEdge and one DupBorder call land on each source's own layer.
            ctx_multi_e = _Ctx(["SolidB", "TrimmedPlaneC"], current_layer=1)
            e_multi = DupEdgeCmd()
            e_multi.feed_option("OutputLayer=Input", ctx_multi_e)
            msg_me, done_me = e_multi.execute(ctx_multi_e)
            self.assertTrue(done_me)
            self.assertIn("5 curve(s)", msg_me)
            by_tag_e = {g.tag: (raw, actual) for g, _, raw, actual in ctx_multi_e.added}
            self.assertEqual(by_tag_e["open1"], (2, 2))
            self.assertEqual(by_tag_e["closed1"], (2, 2))
            self.assertEqual(by_tag_e["trimmed_rim_c"], (3, 3))
            self.assertEqual(by_tag_e["open_c"], (3, 3))

            ctx_multi_b = _Ctx(["TrimmedPlaneB", "TrimmedPlaneC"], current_layer=1)
            b_multi = DupBorderCmd()
            self.assertEqual(b_multi.opt["OutputLayer"], "Input")
            msg_mb, done_mb = b_multi.execute(ctx_multi_b)
            self.assertTrue(done_mb)
            self.assertIn("2 curve(s)", msg_mb)
            by_tag_b = {g.tag: (raw, actual) for g, _, raw, actual in ctx_multi_b.added}
            self.assertEqual(by_tag_b, {"trimmed_rim": (2, 2), "trimmed_rim_c": (3, 3)})

            # 4. Invalid OutputLayer and unimplemented mode options refuse by name.
            bad_msg, bad_done = b_in.feed_option("OutputLayer=TargetObject", ctx_b_in)
            self.assertFalse(bad_done)
            self.assertIn("OutputLayer", bad_msg)
            self.assertEqual(DupBorderCmd().opt["OutputLayer"], "Input")
            mode_msg, mode_done = b_in.on_mode("SelChain", ctx_b_in)
            self.assertFalse(mode_done)
            self.assertIn("SelChain", mode_msg)
            self.assertIn("not implemented yet", mode_msg)

            # 5. Missing-DLL refusal: no Python fallback, no note_change, no added geometry.
            old_env = os.environ.get("NARWHAL_PURE_CORE")
            os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "nonexistent_narwhal_pure_core.dll")
            native_project._reset_for_tests()
            try:
                ctx_missing = _Ctx(["TrimmedPlaneB"], current_layer=1)
                cmd_missing = DupBorderCmd()
                err_msg, err_done = cmd_missing.execute(ctx_missing)
                self.assertTrue(err_done)
                self.assertIn("narwhal_pure_core", err_msg)
                self.assertEqual(ctx_missing.changes, [])
                self.assertEqual(ctx_missing.added, [])
            finally:
                if old_env is None:
                    os.environ.pop("NARWHAL_PURE_CORE", None)
                else:
                    os.environ["NARWHAL_PURE_CORE"] = old_env
                native_project._reset_for_tests()
        finally:
            _DupEdgesBase._sticky_output_layer.clear()


@unittest.skipUnless(_HAVE_RHINO3DM, "requires rhino3dm host environment")
class ProjectCmdHostTests(unittest.TestCase):
    """End-to-end `ProjectCmd` tests exercising real `rhino3dm` + `NarwhalModel`."""

    def _make_ctx(self, view_dir=None, *, is_perspective=False, plane=None):
        from narwhal3d import bridge, commands, cplane, model

        class _Ctx:
            def __init__(self):
                self.model = model.NarwhalModel()
                self.cplane = plane if plane is not None else cplane.WORLD_TOP
                self.view_dir = view_dir
                self.is_perspective = is_perspective
                self._selected = []
                self.added = []
                self.undo = commands.undo.UndoStack()
                self.counters = {}
                self.last_created = None

            def active_cplane(self):
                return self.cplane

            def active_view_direction(self):
                return self.view_dir

            def active_view_is_perspective(self):
                return self.is_perspective

            def selected_objects(self):
                return list(self._selected)

            def geom_by_name(self, name):
                for obj in self.model.file.Objects:
                    if (obj.Attributes.Name or "").lower() == (name or "").lower():
                        return obj.Geometry
                return None

            def object_by_name(self, name):
                return types.SimpleNamespace(name=name) if self.geom_by_name(name) is not None else None

            def add_input(self, geom, name, layer_index=0):
                oid = self.model.add_object(geom, name=name, layer_index=layer_index)
                self._selected = [types.SimpleNamespace(name=name)]
                return oid

            def add_geometry(self, geom, base_name, layer_index=None):
                n = self.counters.get(base_name, 0) + 1
                self.counters[base_name] = n
                display = f"{base_name}{n}"
                oid = self.model.add_object(geom, name=display, layer_index=layer_index)
                self.added.append((geom, base_name, layer_index, display))
                self.last_created = display
                return oid, display

            def begin_undo(self, name):
                return self.undo.begin(name)

            def end_undo(self):
                return self.undo.end()

            def note_change(self, name=None):
                return self.undo.capture(self.model.snapshot())

        return _Ctx(), bridge, commands

    def test_direction_view_oblique_and_missing_camera_refusal(self):
        # 1. With an oblique viewport camera (1, 0, -1), (0, 2, 5) projects to (5, 2, 0).
        ctx, bridge, commands = self._make_ctx(view_dir=(1.0, 0.0, -1.0))
        commands.ProjectCmd._sticky_direction = "CPlaneZ"
        try:
            ctx.add_input(bridge.make_point((0.0, 2.0, 5.0)), "PtView")
            ctx._selected = []
            cmd = commands.ProjectCmd()
            cmd.begin(ctx)
            msg_opt, done_opt = cmd.feed("Direction=View", ctx)
            self.assertFalse(done_opt)
            self.assertEqual(msg_opt, "Direction=View")
            msg, done = cmd.feed("PtView", ctx)
            self.assertTrue(done)
            self.assertEqual(len(ctx.added), 1)
            pt = ctx.added[0][0]
            self.assertAlmostEqual(pt.Location.X, 5.0, places=6)
            self.assertAlmostEqual(pt.Location.Y, 2.0, places=6)
            self.assertAlmostEqual(pt.Location.Z, 0.0, places=6)
            self.assertTrue(ctx.undo.can_undo)

            # 2. Without a viewport camera, Direction=View refuses cleanly with no undo.
            ctx_no_cam, bridge, commands = self._make_ctx(view_dir=None)
            ctx_no_cam.add_input(bridge.make_point((0.0, 2.0, 5.0)), "PtView")
            ctx_no_cam._selected = []
            cmd2 = commands.ProjectCmd()
            cmd2.begin(ctx_no_cam)
            cmd2.feed("Direction=View", ctx_no_cam)
            msg2, done2 = cmd2.feed("PtView", ctx_no_cam)
            self.assertTrue(done2)
            self.assertIn("viewport camera", msg2)
            self.assertEqual(ctx_no_cam.added, [])
            self.assertFalse(ctx_no_cam.undo.can_undo)
        finally:
            commands.ProjectCmd._sticky_direction = "CPlaneZ"

    def test_direction_view_front_circle_rotated_perspective_and_sticky_host(self):
        from narwhal3d import cplane

        commands_mod = None
        try:
            # 1. Front view (direction (0, 1, 0)): circle at y=-5 projected onto
            # Front plane (y=0) shifts every control point by (0, 5, 0) within 1e-12.
            front_plane = cplane.WORLD_FRONT
            ctx_front, bridge, commands_mod = self._make_ctx(
                view_dir=(0.0, 1.0, 0.0), plane=front_plane
            )
            commands_mod.ProjectCmd._sticky_direction = "CPlaneZ"
            circ_xz = bridge.make_circle(
                (1.5, -5.0, 2.0), 3.0, plane=front_plane
            ).ToNurbsCurve()
            ctx_front.add_input(circ_xz, "FrontCircle")
            ctx_front._selected = []
            cmd_f = commands_mod.ProjectCmd()
            cmd_f.begin(ctx_front)
            cmd_f.feed("Direction=View", ctx_front)
            msg_f, done_f = cmd_f.feed("FrontCircle", ctx_front)
            self.assertTrue(done_f, msg_f)
            self.assertEqual(len(ctx_front.added), 1)
            out_front = ctx_front.added[0][0]
            self.assertIsInstance(out_front, r3.NurbsCurve)
            self.assertEqual(out_front.Degree, circ_xz.Degree)
            self.assertEqual(len(out_front.Points), len(circ_xz.Points))
            self.assertEqual(
                [out_front.Knots[k] for k in range(len(out_front.Knots))],
                [circ_xz.Knots[k] for k in range(len(circ_xz.Knots))],
            )
            for k in range(len(circ_xz.Points)):
                p_in = circ_xz.Points[k]
                p_out = out_front.Points[k]
                self.assertAlmostEqual(p_out.W, p_in.W, places=15)
                self.assertAlmostEqual(p_out.X / p_out.W, p_in.X / p_in.W, places=12)
                self.assertAlmostEqual(p_out.Y / p_out.W, p_in.Y / p_in.W + 5.0, places=12)
                self.assertAlmostEqual(p_out.Z / p_out.W, p_in.Z / p_in.W, places=12)

            # Session stickiness: next ProjectCmd defaults to Direction=View.
            self.assertEqual(commands_mod.ProjectCmd().opt["Direction"], "View")

            # 2. Rotated parallel view (3, -4, -5) onto World XY: exact NURBS
            # matching independent affine formula within 1e-12.
            vdir = (3.0, -4.0, -5.0)
            ctx_rot, bridge, commands_mod = self._make_ctx(view_dir=vdir)
            circ_xy = bridge.make_circle((1.0, 2.0, 5.0), 2.0).ToNurbsCurve()
            ctx_rot.add_input(circ_xy, "RotCircle")
            ctx_rot._selected = []
            cmd_r = commands_mod.ProjectCmd()
            cmd_r.begin(ctx_rot)
            msg_r, done_r = cmd_r.feed("RotCircle", ctx_rot)
            self.assertTrue(done_r, msg_r)
            self.assertEqual(len(ctx_rot.added), 1)
            out_rot = ctx_rot.added[0][0]
            self.assertIsInstance(out_rot, r3.NurbsCurve)
            self.assertEqual(out_rot.Degree, circ_xy.Degree)
            self.assertEqual(
                [out_rot.Knots[k] for k in range(len(out_rot.Knots))],
                [circ_xy.Knots[k] for k in range(len(circ_xy.Knots))],
            )
            for k in range(len(circ_xy.Points)):
                p_in = circ_xy.Points[k]
                p_out = out_rot.Points[k]
                xi, yi, zi = p_in.X / p_in.W, p_in.Y / p_in.W, p_in.Z / p_in.W
                want_x = xi - (zi / vdir[2]) * vdir[0]
                want_y = yi - (zi / vdir[2]) * vdir[1]
                self.assertAlmostEqual(p_out.W, p_in.W, places=15)
                self.assertAlmostEqual(p_out.X / p_out.W, want_x, places=12)
                self.assertAlmostEqual(p_out.Y / p_out.W, want_y, places=12)
                self.assertAlmostEqual(p_out.Z / p_out.W, 0.0, places=12)

            # 3. Perspective viewport refuses Direction=View by name with no undo.
            ctx_persp, bridge, commands_mod = self._make_ctx(
                view_dir=(1.0, -1.0, -1.0), is_perspective=True
            )
            ctx_persp.add_input(bridge.make_circle((1.0, 2.0, 5.0), 2.0), "PerspCircle")
            ctx_persp._selected = []
            cmd_p = commands_mod.ProjectCmd()
            cmd_p.begin(ctx_persp)
            msg_p, done_p = cmd_p.feed("PerspCircle", ctx_persp)
            self.assertTrue(done_p)
            self.assertIn("perspective", msg_p.lower())
            self.assertIn("not implemented yet", msg_p)
            self.assertEqual(ctx_persp.added, [])
            self.assertFalse(ctx_persp.undo.can_undo)
        finally:
            if commands_mod is not None:
                commands_mod.ProjectCmd._sticky_direction = "CPlaneZ"

    def test_loose_surface_projection_target_layer_and_single_undo(self):
        ctx, bridge, commands = self._make_ctx()
        layer_cur = ctx.model.add_layer("CurrentLayer")
        layer_inp = ctx.model.add_layer("InputLayer")
        layer_tgt = ctx.model.add_layer("TargetLayer")
        ctx.model.set_current_layer(layer_cur)

        # Build exact parabolic dome NurbsSurface in rhino3dm.
        du, dv, cu, cv, ku, kv, cvs = _parabolic_dome()
        dome = r3.NurbsSurface.Create(3, False, du + 1, dv + 1, cu, cv)
        for i, k in enumerate(ku):
            dome.KnotsU[i] = k
        for j, k in enumerate(kv):
            dome.KnotsV[j] = k
        idx = 0
        for i in range(cu):
            for j in range(cv):
                x, y, z, w = cvs[idx:idx + 4]
                dome.Points[i, j] = r3.Point4d(x * w, y * w, z * w, w)
                idx += 4

        ctx.add_input(bridge.make_line((-4.0, 0.0, 10.0), (4.0, 0.0, 10.0)), "LineA", layer_index=layer_inp)
        ctx.add_input(dome, "DomeSrf", layer_index=layer_tgt)
        ctx._selected = []

        cmd = commands.ProjectCmd()
        cmd.begin(ctx)
        msg_l, done_l = cmd.feed("Loose=Yes", ctx)
        self.assertFalse(done_l)
        self.assertEqual(len(cmd.steps), 2)
        cmd.feed("OutputLayer=TargetObject", ctx)
        msg_1, done_1 = cmd.feed("LineA", ctx)
        self.assertFalse(done_1)
        self.assertIn("Target surface", cmd.prompt)
        msg_2, done_2 = cmd.feed("DomeSrf", ctx)
        self.assertTrue(done_2)
        self.assertIn("approximate", msg_2)
        self.assertIn("max deviation", msg_2)
        self.assertEqual(len(ctx.added), 1)
        out_geom, _base, out_layer, _disp = ctx.added[0]
        self.assertEqual(out_layer, layer_tgt)
        self.assertIsInstance(out_geom, r3.NurbsCurve)
        self.assertAlmostEqual(out_geom.Points[0].Z, 3.36, places=5)
        self.assertAlmostEqual(out_geom.Points[1].Z, 3.36, places=5)
        rec = ctx.undo.undo(ctx.model.snapshot())
        self.assertIsNotNone(rec)
        self.assertEqual(rec.name, "Project")
        self.assertFalse(ctx.undo.can_undo)

    def test_loose_toggle_off_at_step_one_and_named_layer_host(self):
        ctx, bridge, commands = self._make_ctx()
        layer_named = ctx.model.add_layer("CustomOut")
        ctx.add_input(bridge.make_line((0.0, 0.0, 5.0), (4.0, 0.0, 5.0)), "LineB")
        ctx._selected = []

        # Verify _layer_names reads real NarwhalModel.layers() dicts.
        self.assertIn("CustomOut", commands.ProjectCmd._layer_names(ctx))
        self.assertEqual(
            native_project.resolve_output_layer(
                "customout", layer_names=commands.ProjectCmd._layer_names(ctx)
            ),
            layer_named,
        )

        # Verify Loose=Yes -> pick Object (step 1) -> Loose=No executes cleanly.
        cmd = commands.ProjectCmd()
        cmd.begin(ctx)
        cmd.feed("Loose=Yes", ctx)
        msg1, done1 = cmd.feed("LineB", ctx)
        self.assertFalse(done1)
        self.assertEqual(cmd.step_index, 1)
        msg2, done2 = cmd.feed("Loose=No", ctx)
        self.assertTrue(done2)
        self.assertIn("Projected LineB", msg2)
        self.assertEqual(len(ctx.added), 1)

    def test_loose_multiface_box_and_trimmed_disc_host(self):
        ctx, bridge, commands = self._make_ctx()
        from narwhal3d import project as proj_mod

        # Multi-face box (0,0,0)-(10,10,4) + circle at z=20 along -Z -> z=4.
        box = bridge.make_box((0.0, 0.0, 0.0), (10.0, 10.0, 0.0), 4.0)
        circle = bridge.make_circle((5.0, 5.0, 20.0), 2.0)
        res = proj_mod.project_curve_loose(
            circle, box, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Box"
        )
        for i in range(len(res.curve.Points)):
            p = res.curve.Points[i]
            self.assertAlmostEqual(p.Z / p.W, 4.0, places=5)

        # Trimmed disc of radius 3: circle near (2.7, 2.7) must be refused,
        # while a point 1e-3 inside at mid-chord angle pi/64 (r=2.999) MUST succeed.
        disc = r3.Brep.CreateTrimmedPlane(
            r3.Plane.WorldXY(), bridge.make_circle((0.0, 0.0, 0.0), 3.0)
        )
        theta = math.pi / 64.0
        hit_r3 = proj_mod.project_point_loose(
            r3.Point3d(2.999 * math.cos(theta), 2.999 * math.sin(theta), 10.0),
            disc, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Disc",
        )
        self.assertAlmostEqual(hit_r3[2], 0.0, places=5)
        self.assertAlmostEqual(math.hypot(hit_r3[0], hit_r3[1]), 2.999, places=5)

        # Large disc r=100: point 0.05 inside at mid-chord angle pi/64 (r=99.95) MUST succeed.
        disc100 = r3.Brep.CreateTrimmedPlane(
            r3.Plane.WorldXY(), bridge.make_circle((0.0, 0.0, 0.0), 100.0)
        )
        hit_r100 = proj_mod.project_point_loose(
            r3.Point3d(99.95 * math.cos(theta), 99.95 * math.sin(theta), 10.0),
            disc100, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Disc100",
        )
        self.assertAlmostEqual(hit_r100[2], 0.0, places=5)
        self.assertAlmostEqual(math.hypot(hit_r100[0], hit_r100[1]), 99.95, places=5)

        # Circle r=0.39 at (2.6, 0) on r=3 disc: curve stays inside r=2.99,
        # but corner NURBS control point lies at ~3.015 -> clear control-point refusal.
        cv_outside = bridge.make_circle((2.6, 0.0, 10.0), 0.39)
        with self.assertRaisesRegex(
            ValueError,
            r"control point \d+ fell outside target face trim.*Loose projects NURBS control points",
        ):
            proj_mod.project_curve_loose(
                cv_outside, disc, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Disc"
            )

        outside = bridge.make_circle((2.7, 2.7, 10.0), 0.15)
        with self.assertRaisesRegex(ValueError, "fell outside target face trim"):
            proj_mod.project_curve_loose(
                outside, disc, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Disc"
            )
        inside = bridge.make_circle((0.5, 0.5, 10.0), 0.5)
        res_in = proj_mod.project_curve_loose(
            inside, disc, (0.0, 0.0, -1.0), tolerance=0.01, target_name="Disc"
        )
        for i in range(len(res_in.curve.Points)):
            p = res_in.curve.Points[i]
            self.assertAlmostEqual(p.Z / p.W, 0.0, places=5)
            self.assertLess(math.hypot(p.X / p.W, p.Y / p.W), 3.0)

        # Real rhino3dm NurbsSurface + real rhino3dm NURBS curves for outer [-5,5]^2
        # and inner circular hole r=3: points at r=2.997 and r=2.999 MUST be refused.
        outer_poly = r3.PolylineCurve([
            r3.Point3d(-5.0, -5.0, 0.0),
            r3.Point3d(5.0, -5.0, 0.0),
            r3.Point3d(5.0, 5.0, 0.0),
            r3.Point3d(-5.0, 5.0, 0.0),
            r3.Point3d(-5.0, -5.0, 0.0),
        ])
        sq_brep = r3.Brep.CreateTrimmedPlane(r3.Plane.WorldXY(), outer_poly)
        srf_args = proj_mod._nurbs_surface_arrays(sq_brep.Faces[0].ToNurbsSurface())
        outer_loops = proj_mod._extract_face_trim_loops(sq_brep, sq_brep.Faces[0])
        hole_nc = bridge.make_circle((0.0, 0.0, 0.0), 3.0).ToNurbsCurve()
        hole_edge = (*proj_mod._nurbs_curve_arrays(hole_nc), True)
        holed_loops = list(outer_loops) + [(False, [hole_edge])]
        hole_results = native_project.project_points_onto_brep_faces(
            [(*srf_args, holed_loops)],
            [
                (2.997 * math.cos(theta), 2.997 * math.sin(theta), 10.0),
                (2.999 * math.cos(theta), 2.999 * math.sin(theta), 10.0),
                (3.01 * math.cos(theta), 3.01 * math.sin(theta), 10.0),
            ],
            (0.0, 0.0, -1.0),
            0.01,
        )
        self.assertEqual(hole_results[0][0], native_project.TRIM_STATUS_OUTSIDE_TRIM)
        self.assertEqual(hole_results[1][0], native_project.TRIM_STATUS_OUTSIDE_TRIM)
        self.assertEqual(hole_results[2][0], native_project.TRIM_STATUS_HIT)

    def test_dupedge_dupborder_output_layer_trimmed_plane_undo_and_save_reload(self):
        """#453 host integration: DupEdge & DupBorder OutputLayer=Current/Input,
        trimmed plane on layer B, session stickiness, Undo/Redo, and .3dm save/reload."""
        import tempfile

        ctx, bridge, commands = self._make_ctx()
        layer_a = ctx.model.add_layer("LayerA_Current")
        layer_b = ctx.model.add_layer("LayerB_Input")
        ctx.model.set_current_layer(layer_a)

        box = bridge.make_box((0.0, 0.0, 0.0), (2.0, 3.0, 0.0), 4.0)
        ctx.add_input(box, "BoxB", layer_index=layer_b)
        trimmed = r3.Brep.CreateTrimmedPlane(
            r3.Plane.WorldXY(), bridge.make_circle((0.0, 0.0, 0.0), 3.0)
        )
        ctx.add_input(trimmed, "TrimmedB", layer_index=layer_b)

        def _obj_layer(name):
            for obj in ctx.model.file.Objects:
                if (obj.Attributes.Name or "").lower() == name.lower():
                    return int(obj.Attributes.LayerIndex)
            return None

        commands._DupEdgesBase._sticky_output_layer.clear()
        try:
            # DupEdge default OutputLayer=Current -> Layer A.
            ctx._selected = [types.SimpleNamespace(name="BoxB")]
            cmd = commands.DupEdgeCmd()
            msg, done = cmd.begin(ctx)
            self.assertTrue(done, msg)
            edge_names_cur = [d for _, b, _, d in ctx.added if b == "Edge"]
            self.assertEqual(len(edge_names_cur), 12)
            self.assertEqual({_obj_layer(n) for n in edge_names_cur}, {layer_a})

            # DupEdge interactive OutputLayer=Input -> Layer B, sticky across runs.
            ctx._selected = []
            before_count = len(ctx.added)
            cmd_in = commands.DupEdgeCmd()
            cmd_in.begin(ctx)
            msg_opt, done_opt = cmd_in.feed("OutputLayer=Input", ctx)
            self.assertFalse(done_opt)
            self.assertEqual(msg_opt, "OutputLayer=Input")
            cmd_in.feed("BoxB", ctx)
            msg_run, done_run = cmd_in.feed("", ctx)
            self.assertTrue(done_run, msg_run)
            edge_names_in = [d for _, b, _, d in ctx.added[before_count:] if b == "Edge"]
            self.assertEqual(len(edge_names_in), 12)
            self.assertEqual({_obj_layer(n) for n in edge_names_in}, {layer_b})
            self.assertEqual(commands.DupEdgeCmd().opt["OutputLayer"], "Input")

            # DupBorder on trimmed plane (Layer B) with OutputLayer=Input -> Layer B.
            ctx._selected = []
            before_border = len(ctx.added)
            b_cmd = commands.DupBorderCmd()
            b_cmd.begin(ctx)
            b_cmd.feed("OutputLayer=Input", ctx)
            b_cmd.feed("TrimmedB", ctx)
            msg_b, done_b = b_cmd.feed("", ctx)
            self.assertTrue(done_b, msg_b)
            border_names = [d for _, b, _, d in ctx.added[before_border:] if b == "Border"]
            self.assertEqual(len(border_names), 1)
            self.assertEqual(_obj_layer(border_names[0]), layer_b)
            self.assertEqual(commands.DupBorderCmd().opt["OutputLayer"], "Input")

            # Undo removes border curve; Redo restores it on Layer B.
            self.assertTrue(ctx.undo.can_undo)
            self.assertIsNotNone(
                ctx.undo.undo(ctx.model.snapshot(), restore=ctx.model.restore)
            )
            self.assertIsNone(_obj_layer(border_names[0]))
            self.assertTrue(ctx.undo.can_redo)
            self.assertIsNotNone(
                ctx.undo.redo(ctx.model.snapshot(), restore=ctx.model.restore)
            )
            self.assertEqual(_obj_layer(border_names[0]), layer_b)

            # Save and reload preserves exact layer assignments for Current and Input curves.
            with tempfile.TemporaryDirectory() as tmp:
                path = os.path.join(tmp, "dupedge_layers.3dm")
                ctx.model.file.Write(path, 7)
                reloaded = r3.File3dm.Read(path)
                by_name = {
                    (o.Attributes.Name or ""): int(o.Attributes.LayerIndex)
                    for o in reloaded.Objects
                }
                self.assertEqual(by_name[edge_names_cur[0]], layer_a)
                self.assertEqual(by_name[edge_names_in[0]], layer_b)
                self.assertEqual(by_name[border_names[0]], layer_b)
        finally:
            commands._DupEdgesBase._sticky_output_layer.clear()


if __name__ == "__main__":
    unittest.main(verbosity=2)
