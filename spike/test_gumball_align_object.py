"""Parity, FFI boundary, refusal, and transform-tracking tests for Gumball Object alignment.

Standalone tests verify ``narwhal3d.native_gumball_frame``, ``narwhal3d.gumball``,
``narwhal3d.cplane``, and the compiled ``narwhal_pure_core`` C ABI exports directly
with an independent mathematical oracle.

Full ``rhino3dm`` + ``GumballAlignmentCmd`` + ``bridge.transform_geometry`` tests
run automatically when ``rhino3dm`` is available in the active Python environment.
"""
from __future__ import annotations

import ctypes
import importlib.util
import math
import os
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = pkg


def _load_pkg_module(name, rel):
    full = f"narwhal3d.{name}"
    if full in sys.modules:
        return sys.modules[full]
    spec = importlib.util.spec_from_file_location(full, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[full] = mod
    spec.loader.exec_module(mod)
    return mod


cplane = _load_pkg_module("cplane", "narwhal3d/cplane.py")
gumball = _load_pkg_module("gumball", "narwhal3d/gumball.py")
native_gumball_frame = _load_pkg_module("native_gumball_frame", "narwhal3d/native_gumball_frame.py")
native_selection = _load_pkg_module("native_selection", "narwhal3d/native_selection.py")

try:
    import rhino3dm as r3
    _HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    _HAVE_RHINO3DM = False


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _cross(a, b):
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def _norm(v):
    return math.sqrt(_dot(v, v))


def _unit(v):
    n = _norm(v)
    return (v[0] / n, v[1] / n, v[2] / n)


def _sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _mat_mul_pt(m, p):
    return (
        m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
        m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
        m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
    )


def _mat_mul_vec(m, v):
    return (
        m[0] * v[0] + m[1] * v[1] + m[2] * v[2],
        m[4] * v[0] + m[5] * v[1] + m[6] * v[2],
        m[8] * v[0] + m[9] * v[1] + m[10] * v[2],
    )


def _rot_z_translate(angle_rad, tx, ty, tz, sx=1.0, sy=1.0, sz=1.0):
    c, s = math.cos(angle_rad), math.sin(angle_rad)
    return [
        sx * c, -sy * s, 0.0, tx,
        sx * s,  sy * c, 0.0, ty,
        0.0,     0.0,     sz, tz,
        0.0,     0.0,     0.0, 1.0,
    ]


def _mat4_mul(a, b):
    out = [0.0] * 16
    for r in range(4):
        for c in range(4):
            out[r * 4 + c] = sum(a[r * 4 + k] * b[k * 4 + c] for k in range(4))
    return out


class _PlaneStub:
    def __init__(self, origin, xaxis, yaxis):
        self.Origin = origin
        self.XAxis = xaxis
        self.YAxis = yaxis


class _PrimStub:
    def __init__(self, plane):
        self.Plane = plane


class _CircleCurveStub:
    def __init__(self, plane):
        self._plane = plane

    def TryGetCircle(self):
        return _PrimStub(self._plane)


class _LineCurveStub:
    def __init__(self, start, end):
        self.PointAtStart = start
        self.PointAtEnd = end
        d = _sub(end, start)
        self.TangentAtStart = _unit(d)

    def IsLinear(self):
        return True


class _FreeCurveStub:
    def __init__(self, pts, planar=False, tangent_start=None, normal_start=None):
        self._pts = list(pts)
        self._planar = planar
        self.TangentAtStart = tangent_start
        self._normal_start = normal_start
        self.Domain = types.SimpleNamespace(T0=0.0, T1=float(len(pts) - 1))

    def IsPlanar(self):
        return self._planar

    def PointAt(self, t):
        idx = min(len(self._pts) - 1, max(0, int(round(t))))
        return self._pts[idx]

    def DerivativeAt(self, _t, order):
        if order >= 2 and self._normal_start is not None:
            return [self._pts[0], self.TangentAtStart, self._normal_start]
        return [self._pts[0], self.TangentAtStart]


class _PlanarSurfaceStub:
    def __init__(self, origin, u_dir, v_dir, planar=True):
        self._origin = origin
        self._u = u_dir
        self._v = v_dir
        self._planar = planar
        self._normal = _unit(_cross(u_dir, v_dir))

    def IsPlanar(self):
        return self._planar

    def Domain(self, direction):
        return types.SimpleNamespace(T0=0.0, T1=1.0)

    def PointAt(self, u, v):
        return (
            self._origin[0] + self._u[0] * u + self._v[0] * v,
            self._origin[1] + self._u[1] * u + self._v[1] * v,
            self._origin[2] + self._u[2] * u + self._v[2] * v,
        )

    def NormalAt(self, _u, _v):
        return self._normal


class _SingleFaceBrepStub:
    def __init__(self, surface):
        self.Faces = [_FaceStub(surface)]


class _FaceStub:
    def __init__(self, surface):
        self._s = surface

    def UnderlyingSurface(self):
        return self._s

    def IsPlanar(self):
        return self._s.IsPlanar()

    def Domain(self, d):
        return self._s.Domain(d)

    def NormalAt(self, u, v):
        return self._s.NormalAt(u, v)


class _MultiFaceBrepStub:
    def __init__(self, faces):
        self.Faces = faces


class Mesh:
    pass


class Point:
    pass


class TextDot:
    pass


class GumballObjectFrameNativeTests(unittest.TestCase):
    def setUp(self):
        native_gumball_frame._reset_for_tests()

    def _assert_orthonormal_rh(self, frame, tol=1e-11):
        self.assertIsNotNone(frame)
        o, x, y, z = frame
        self.assertEqual(len(o), 3)
        self.assertAlmostEqual(_norm(x), 1.0, delta=tol)
        self.assertAlmostEqual(_norm(y), 1.0, delta=tol)
        self.assertAlmostEqual(_norm(z), 1.0, delta=tol)
        self.assertAlmostEqual(_dot(x, y), 0.0, delta=tol)
        self.assertAlmostEqual(_dot(y, z), 0.0, delta=tol)
        self.assertAlmostEqual(_dot(z, x), 0.0, delta=tol)
        c = _cross(x, y)
        self.assertAlmostEqual(_norm(_sub(c, z)), 0.0, delta=tol)

    def _assert_vec_close(self, actual, expected, tol=1e-11):
        self.assertAlmostEqual(_norm(_sub(actual, expected)), 0.0, delta=tol)

    def test_native_library_loads_and_counts_calls(self):
        self.assertIsNotNone(
            native_gumball_frame._lib(),
            "narwhal_pure_core shared library must be built/discoverable via NARWHAL_PURE_CORE",
        )
        before = native_gumball_frame._native_calls
        frame = native_gumball_frame.frame_from_plane(
            (1.0, 2.0, 3.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0))
        self._assert_orthonormal_rh(frame)
        self.assertEqual(native_gumball_frame._native_calls, before + 1)

    def test_planar_curve_surface_face_and_picture_frames(self):
        # OURS: Planar circle uses its plane's origin, X, Y, and right-handed normal Z.
        s = math.sqrt(0.5)
        circle = _CircleCurveStub(_PlaneStub((2.0, 3.0, 4.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)))
        frame, reason = native_gumball_frame.object_frame_for_geometry(circle)
        self.assertIsNone(reason)
        self._assert_orthonormal_rh(frame)
        self._assert_vec_close(frame[0], (2.0, 3.0, 4.0))
        self._assert_vec_close(frame[1], (0.0, 1.0, 0.0))
        self._assert_vec_close(frame[2], (0.0, 0.0, 1.0))
        self._assert_vec_close(frame[3], (1.0, 0.0, 0.0))

        # OURS: Planar surface / single planar face preserves U direction as X and normal as Z.
        surf = _PlanarSurfaceStub((0.0, 0.0, 0.0), (s, s, 0.0), (-s, s, 0.0), planar=True)
        sf, sreason = native_gumball_frame.object_frame_for_geometry(surf)
        self.assertIsNone(sreason)
        self._assert_orthonormal_rh(sf)
        self._assert_vec_close(sf[1], (s, s, 0.0))
        self._assert_vec_close(sf[3], (0.0, 0.0, 1.0))

        face_brep = _SingleFaceBrepStub(surf)
        ff, freason = native_gumball_frame.object_frame_for_geometry(face_brep)
        self.assertIsNone(freason)
        self._assert_orthonormal_rh(ff)
        self._assert_vec_close(ff[1], (s, s, 0.0))
        self._assert_vec_close(ff[3], (0.0, 0.0, 1.0))

        # OURS: Picture frame orthonormalizes sheared u/v vectors while preserving u and u x v.
        pic_obj = object()
        pf, preason = native_gumball_frame.object_frame_for_geometry(
            pic_obj,
            picture_frame={"origin": [5.0, 6.0, 7.0], "u": [3.0, 0.0, 0.0], "v": [1.0, 2.0, 0.0]},
        )
        self.assertIsNone(preason)
        self._assert_orthonormal_rh(pf)
        self._assert_vec_close(pf[0], (5.0, 6.0, 7.0))
        self._assert_vec_close(pf[1], (1.0, 0.0, 0.0))
        self._assert_vec_close(pf[2], (0.0, 1.0, 0.0))
        self._assert_vec_close(pf[3], (0.0, 0.0, 1.0))

    def test_nonplanar_curve_and_straight_line_tangent_frames(self):
        # OURS: Straight line aligns X along tangent with deterministic world-up fallback (+Z or +Y).
        horiz = _LineCurveStub((1.0, 2.0, 3.0), (5.0, 2.0, 3.0))
        fh, r = native_gumball_frame.object_frame_for_geometry(horiz)
        self.assertIsNone(r)
        self._assert_orthonormal_rh(fh)
        self._assert_vec_close(fh[0], (1.0, 2.0, 3.0))
        self._assert_vec_close(fh[1], (1.0, 0.0, 0.0))
        self._assert_vec_close(fh[2], (0.0, 0.0, 1.0))
        self._assert_vec_close(fh[3], (0.0, -1.0, 0.0))

        vert = _LineCurveStub((0.0, 0.0, 0.0), (0.0, 0.0, 4.0))
        fv, r2 = native_gumball_frame.object_frame_for_geometry(vert)
        self.assertIsNone(r2)
        self._assert_orthonormal_rh(fv)
        self._assert_vec_close(fv[1], (0.0, 0.0, 1.0))
        self._assert_vec_close(fv[2], (0.0, 1.0, 0.0))

        # OURS: Non-planar 3D helix uses start point, unit start tangent X, normal Y, binormal Z.
        pts = [
            (math.cos(t), math.sin(t), 0.5 * t)
            for t in (0.0, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0)
        ]
        helix = _FreeCurveStub(
            pts,
            planar=False,
            tangent_start=(0.0, 1.0, 0.5),
            normal_start=(-1.0, 0.0, 0.0),
        )
        f3, r3_err = native_gumball_frame.object_frame_for_geometry(helix)
        self.assertIsNone(r3_err)
        self._assert_orthonormal_rh(f3)
        self._assert_vec_close(f3[0], (1.0, 0.0, 0.0))
        self._assert_vec_close(f3[1], _unit((0.0, 1.0, 0.5)))
        self._assert_vec_close(f3[2], (-1.0, 0.0, 0.0))

    def test_primitives_follow_recipe_xform_and_transforms(self):
        # OURS: Primitive solid recipes use affine xform columns + canonical primitive center.
        xf = _rot_z_translate(math.radians(30.0), 10.0, 20.0, 30.0)
        box_recipe = {"kind": "box", "dx": 4.0, "dy": 2.0, "dz": 6.0, "xform": xf}
        fb, rb = native_gumball_frame.object_frame_for_geometry(object(), recipe=box_recipe)
        self.assertIsNone(rb)
        self._assert_orthonormal_rh(fb)
        c30, s30 = math.cos(math.radians(30.0)), math.sin(math.radians(30.0))
        self._assert_vec_close(fb[1], (c30, s30, 0.0))
        self._assert_vec_close(fb[2], (-s30, c30, 0.0))
        self._assert_vec_close(fb[3], (0.0, 0.0, 1.0))
        self._assert_vec_close(fb[0], _mat_mul_pt(xf, (2.0, 1.0, 3.0)))

        # Rotating & translating the primitive updates its Object frame accordingly.
        delta = _rot_z_translate(math.radians(45.0), -3.0, 7.0, 2.0)
        moved_xf = _mat4_mul(delta, xf)
        box_moved = dict(box_recipe, xform=moved_xf)
        fb2, rb2 = native_gumball_frame.object_frame_for_geometry(object(), recipe=box_moved)
        self.assertIsNone(rb2)
        self._assert_orthonormal_rh(fb2)
        c75, s75 = math.cos(math.radians(75.0)), math.sin(math.radians(75.0))
        self._assert_vec_close(fb2[1], (c75, s75, 0.0))
        self._assert_vec_close(fb2[2], (-s75, c75, 0.0))
        self._assert_vec_close(fb2[0], _mat_mul_pt(delta, fb[0]))

        # Ellipsoid (non-uniformly scaled sphere recipe) retains orthonormal axes.
        ellipsoid_xf = _rot_z_translate(math.radians(60.0), 1.0, 2.0, 3.0, sx=2.0, sy=5.0, sz=3.0)
        for kind, extra in (
            ("cylinder", {"radius": 2.0, "height": 8.0}),
            ("cone", {"radius": 2.0, "height": 5.0}),
            ("truncated_cone", {"radius": 2.0, "top": 1.0, "height": 4.0}),
            ("tube", {"outer": 3.0, "inner": 1.0, "height": 6.0}),
            ("torus", {"major": 5.0, "minor": 1.0}),
            ("sphere", {"radius": 1.0}),
        ):
            rec = {"kind": kind, "xform": ellipsoid_xf, **extra}
            fp, rp = native_gumball_frame.object_frame_for_geometry(object(), recipe=rec)
            self.assertIsNone(rp, kind)
            self._assert_orthonormal_rh(fp)
            self._assert_vec_close(fp[1], (math.cos(math.radians(60.0)), math.sin(math.radians(60.0)), 0.0))

    def test_unsupported_types_and_missing_native_lib_refuse_explicitly(self):
        # Unsupported types keep explicit refusal with zero silent fallback.
        for bad_obj, rec, expected_substr in (
            (Mesh(), None, "Mesh"),
            (Point(), None, "Point"),
            (TextDot(), None, "TextDot"),
            (_PlanarSurfaceStub((0, 0, 0), (1, 0, 0), (0, 1, 0), planar=False), None, "non-planar"),
            (_MultiFaceBrepStub([object(), object()]), {"kind": "boolean"}, "boolean"),
            (_MultiFaceBrepStub([object(), object()]), {"kind": "polyhedron"}, "polyhedron"),
            (_MultiFaceBrepStub([object(), object()]), None, "_MultiFaceBrepStub"),
        ):
            frame, reason = native_gumball_frame.object_frame_for_geometry(bad_obj, recipe=rec)
            self.assertIsNone(frame)
            self.assertIsNotNone(reason)
            self.assertIn(expected_substr, reason)

        # Missing native DLL must refuse explicitly and never run a Python fallback solver.
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "missing_pure_core_xyz.dll")}):
            native_gumball_frame._reset_for_tests()
            circle = _CircleCurveStub(_PlaneStub((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0)))
            frame, reason = native_gumball_frame.object_frame_for_geometry(circle)
            self.assertIsNone(frame)
            self.assertIn("unavailable", reason)

    def test_c_abi_rejects_short_null_and_overlap_buffers(self):
        lib = native_gumball_frame._lib()
        self.assertIsNotNone(lib)
        dp = ctypes.POINTER(ctypes.c_double)

        plane = (ctypes.c_double * 9)(0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0)
        short = (ctypes.c_double * 4)(-99.0, -99.0, -99.0, -99.0)
        self.assertEqual(lib.narwhal_pure_core_gumball_frame_from_plane_v1(plane, 9, short, 4), 1)
        self.assertEqual(list(short), [-99.0, -99.0, -99.0, -99.0])

        overlap = (ctypes.c_double * 16)(
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        )
        self.assertEqual(
            lib.narwhal_pure_core_gumball_frame_from_xform_v1(
                overlap, 16, dp(), 0, overlap, 12),
            -1,
        )
        self.assertEqual(lib.narwhal_pure_core_gumball_frame_from_normal_v1(dp(), 6, dp(), 0, overlap, 12), -1)


class GumballModuleAlignmentTests(unittest.TestCase):
    def test_gumball_module_wires_object_alignment_without_silent_fallback(self):
        self.assertEqual(gumball.DEFAULT_ALIGNMENT, "CPlane")
        self.assertTrue(gumball.ALIGNMENTS["Object"])
        self.assertTrue(gumball.alignment_is_implemented("Object"))
        self.assertEqual(gumball.canonical_alignment("object"), "Object")

        menu_entry = gumball.menu_entry("align_object")
        self.assertEqual(menu_entry, ("Align to Object", "align_object", True))
        self.assertTrue(gumball.menu_is_implemented("align_object"))

        cp = cplane.WORLD_TOP
        wf = cplane.WORLD_TOP
        vf = cplane.WORLD_FRONT
        obj_f = cplane.CPlane((5.0, 6.0, 7.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))

        self.assertIs(
            gumball.frame_for_alignment("Object", cplane_frame=cp, world_frame=wf,
                                        view_frame=vf, object_frame=obj_f),
            obj_f,
        )
        # No silent fallback to CPlane or World when object_frame is unavailable.
        self.assertIsNone(
            gumball.frame_for_alignment("Object", cplane_frame=cp, world_frame=wf,
                                        view_frame=vf, object_frame=None)
        )
        msg = gumball.alignment_not_implemented_message("Object", reason="Mesh")
        self.assertIn("Mesh", msg)
        self.assertIn("not implemented yet", msg)

    def test_oriented_bbox_center_and_axes_follow_object_transform(self):
        # Verify full pipeline: Rust pure_core -> native_gumball_frame -> gumball.frame_for_alignment
        # -> the required selection core's CPlane-oriented bbox centre.
        dx, dy, dz = 4.0, 2.0, 6.0
        local_corners = [
            (x, y, z)
            for x in (0.0, dx)
            for y in (0.0, dy)
            for z in (0.0, dz)
        ]
        xf0 = _rot_z_translate(math.radians(25.0), 3.0, -4.0, 1.0)
        recipe0 = {"kind": "box", "dx": dx, "dy": dy, "dz": dz, "xform": xf0}
        f0, r0 = native_gumball_frame.object_frame_for_geometry(object(), recipe=recipe0)
        self.assertIsNone(r0)
        plane0 = gumball.frame_for_alignment(
            "Object", object_frame=cplane.CPlane(f0[0], f0[1], f0[2]))
        pts0 = [_mat_mul_pt(xf0, p) for p in local_corners]
        center0 = native_selection.oriented_bbox_center(pts0, plane0)
        # Independent: the object frame is the box frame, so the centre is the
        # transformed local box centre (dx/2, dy/2, dz/2).
        self.assertAlmostEqual(
            _norm(_sub(center0, _mat_mul_pt(xf0, (dx / 2, dy / 2, dz / 2)))), 0.0, delta=1e-11)

        delta = _rot_z_translate(math.radians(55.0), -12.0, 9.0, 4.5)
        xf1 = _mat4_mul(delta, xf0)
        recipe1 = {"kind": "box", "dx": dx, "dy": dy, "dz": dz, "xform": xf1}
        f1, r1 = native_gumball_frame.object_frame_for_geometry(object(), recipe=recipe1)
        self.assertIsNone(r1)
        plane1 = gumball.frame_for_alignment(
            "Object", object_frame=cplane.CPlane(f1[0], f1[1], f1[2]))
        pts1 = [_mat_mul_pt(xf1, p) for p in local_corners]
        center1 = native_selection.oriented_bbox_center(pts1, plane1)

        expected_center1 = _mat_mul_pt(delta, center0)
        expected_x1 = _mat_mul_vec(delta, plane0.xaxis)
        expected_y1 = _mat_mul_vec(delta, plane0.yaxis)
        expected_z1 = _mat_mul_vec(delta, plane0.zaxis)
        self.assertAlmostEqual(_norm(_sub(center1, expected_center1)), 0.0, delta=1e-11)
        self.assertAlmostEqual(_norm(_sub(plane1.xaxis, expected_x1)), 0.0, delta=1e-11)
        self.assertAlmostEqual(_norm(_sub(plane1.yaxis, expected_y1)), 0.0, delta=1e-11)
        self.assertAlmostEqual(_norm(_sub(plane1.zaxis, expected_z1)), 0.0, delta=1e-11)


@unittest.skipUnless(_HAVE_RHINO3DM, "rhino3dm not installed in this Python runtime")
class GumballRhino3dmCommandAndTransformTests(unittest.TestCase):
    def test_rhino3dm_geometries_command_refusal_and_transform_tracking(self):
        bridge = _load_pkg_module("bridge", "narwhal3d/bridge.py")
        commands = _load_pkg_module("commands", "narwhal3d/commands.py")
        model_mod = _load_pkg_module("model", "narwhal3d/model.py")

        # 1. Planar circle rotated in 3D tracks rotation and translation.
        pl = cplane.CPlane((1.0, 2.0, 3.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))
        circ = bridge.make_circle((1.0, 2.0, 3.0), 4.0, plane=pl)
        f0, r0 = native_gumball_frame.object_frame_for_geometry(circ)
        self.assertIsNone(r0)
        self.assertAlmostEqual(_dot(f0[3], (1.0, 0.0, 0.0)), 1.0, delta=1e-9)

        xf = r3.Transform.Multiply(
            r3.Transform.Translation(10.0, -5.0, 2.0),
            r3.Transform.Rotation(math.pi / 2.0, r3.Vector3d(0, 0, 1), r3.Point3d(0, 0, 0)),
        )
        circ_moved = bridge.transform_geometry(circ, xf)
        f1, r1 = native_gumball_frame.object_frame_for_geometry(circ_moved)
        self.assertIsNone(r1)
        self.assertAlmostEqual(_dot(f1[3], (0.0, 1.0, 0.0)), 1.0, delta=1e-9)

        # 2. Unsupported rhino3dm geometry (Point, Mesh) refuses explicitly.
        pt = r3.Point(r3.Point3d(1.0, 2.0, 3.0))
        fp, rp = native_gumball_frame.object_frame_for_geometry(pt)
        self.assertIsNone(fp)
        self.assertIn("Point", rp)

        # 3. GumballAlignmentCmd refuses unsupported type and keeps current alignment.
        class _FakeUI:
            def __init__(self):
                self.cur = "CPlane"
                self.refusal = None

            def gumball_alignment(self):
                return self.cur

            def gumball_alignment_refusal(self, _name):
                return self.refusal

            def set_gumball_alignment(self, name):
                if name == "Object":
                    self.refusal = "Mesh"
                    return None
                self.cur = name
                return name

        fake_ui = _FakeUI()
        with patch.dict(sys.modules, {"narwhal3d.ui": fake_ui}):
            cmd = commands.GumballAlignmentCmd()
            ctx = commands.NarwhalContext(model_mod.NarwhalModel())
            cmd.begin(ctx)
            msg, done = cmd.on_mode("Object", ctx)
            self.assertTrue(done)
            self.assertIn("Mesh", msg)
            self.assertEqual(fake_ui.cur, "CPlane")


class GumballRotateShiftAndSnapTests(unittest.TestCase):
    """Owner report #157: Shift-rotate steps 45 degrees; rotation never object-snaps."""

    def test_shift_steps_are_45_degrees(self):
        for raw, want in ((50.0, 45.0), (22.0, 0.0), (23.0, 45.0), (-70.0, -90.0),
                          (100.0, 90.0), (120.0, 135.0)):
            got = math.degrees(gumball.shift_rotate_angle(math.radians(raw)))
            self.assertAlmostEqual(got, want, places=9, msg=f"raw {raw}")

    def test_rotate_drag_ignores_object_snaps(self):
        self.assertFalse(gumball.snappy_applies(gumball.ROTATE))
        self.assertTrue(gumball.snappy_applies(gumball.ORIGIN))

    def test_ui_rotate_branch_uses_the_policy(self):
        src = (ROOT / "narwhal3d" / "ui.py").read_text(encoding="utf-8")
        start = src.index("    elif kind == gumball.ROTATE:")
        block = src[start:src.index("    elif kind ==", start + 10)]
        self.assertIn("gumball.shift_rotate_angle(", block)
        self.assertNotIn("_gumball_snap_point(", block)
        self.assertNotIn("snap_at(", block)


if __name__ == "__main__":
    unittest.main(verbosity=2)
