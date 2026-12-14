#!/usr/bin/env python3
"""Pure-core DLL and isolated LineCmd verification for Issue #34 line modes.

Tests:
1. Direct C ABI parity via ``narwhal3d/native_line_modes.py`` against the compiled
   ``narwhal_pure_core`` shared library (Normal, Extension, project_end, PointOnCurve,
   2Curves analytic + exact NURBS curves, and missing-library explicit refusal).
2. End-to-end ``LineCmd`` integration for ``Normal``, ``Extension``, ``PointOnCurve``,
   and ``2Curves`` using lightweight mock geometry, cleanly isolating and restoring
   both ``sys.modules`` and ``narwhal3d`` package attributes.

Run:
  NARWHAL_PURE_CORE=<path-to-narwhal_pure_core> python spike/test_pure_core_line_modes.py
"""
from __future__ import annotations

import importlib.util
import math
import os
from pathlib import Path
import sys
import types

ROOT = Path(__file__).resolve().parents[1]

checks = []


def check(ok: bool, label: str):
    checks.append((bool(ok), label))
    print(("  ok   " if ok else "  FAIL ") + label)


def near3(a, b, tol=1e-9):
    return a is not None and b is not None and math.dist(a, b) <= tol


def _load_direct(mod_name: str, rel_path: str):
    spec = importlib.util.spec_from_file_location(mod_name, ROOT / rel_path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[mod_name] = mod
    spec.loader.exec_module(mod)
    return mod


# ---------------------------------------------------------------------------
# Part 1: Direct C ABI verification via narwhal3d/native_line_modes.py
# ---------------------------------------------------------------------------
print("\n-- Part 1: native_line_modes C ABI --")

_saved_modules = dict(sys.modules)
_pkg = sys.modules.get("narwhal3d")
_had_pkg = _pkg is not None
_saved_pkg_attrs = dict(_pkg.__dict__) if _had_pkg else {}

try:
    if not _had_pkg:
        _pkg = types.ModuleType("narwhal3d")
        _pkg.__path__ = [str(ROOT / "narwhal3d")]
        sys.modules["narwhal3d"] = _pkg

    nlm = _load_direct("narwhal3d.native_line_modes", "narwhal3d/native_line_modes.py")
    setattr(_pkg, "native_line_modes", nlm)

    # Normal: surface normal normalized
    d = nlm.solve_normal(True, (0.0, 0.0, 4.0), (0.0, 0.0, 1.0), (1.0, 0.0, 0.0))
    check(near3(d, (0.0, 0.0, 1.0)), f"solve_normal surface -> (0,0,1) ({d})")

    # Normal: curve in Top CPlane (straight -> CPlane perpendicular fallback)
    d = nlm.solve_normal(False, (3.0, 0.0, 0.0), (0.0, 0.0, 1.0), (1.0, 0.0, 0.0))
    check(near3(d, (0.0, 1.0, 0.0)), f"solve_normal straight curve +X -> +Y ({d})")

    # Normal: 3D curve prefers principal normal (curvature) over CPlane perpendicular
    inv_s2 = math.sqrt(0.5)
    d = nlm.solve_normal(
        False,
        (-inv_s2, 0.0, inv_s2),
        (0.0, 0.0, 1.0),
        (1.0, 0.0, 0.0),
        (-inv_s2, 0.0, -inv_s2),
    )
    check(near3(d, (-inv_s2, 0.0, -inv_s2), tol=1e-12),
          f"solve_normal 3D curve prefers principal normal ({d})")

    # Extension: near start vs near end
    orig, ext_d = nlm.solve_extension(
        (0.2, 0.0, 0.0), (0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (10.0, 0.0, 0.0), (1.0, 0.0, 0.0)
    )
    check(near3(orig, (0.0, 0.0, 0.0)) and near3(ext_d, (-1.0, 0.0, 0.0)),
          f"solve_extension near start -> (0,0,0), (-1,0,0) ({orig}, {ext_d})")
    orig, ext_d = nlm.solve_extension(
        (9.8, 0.0, 0.0), (0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (10.0, 0.0, 0.0), (1.0, 0.0, 0.0)
    )
    check(near3(orig, (10.0, 0.0, 0.0)) and near3(ext_d, (1.0, 0.0, 0.0)),
          f"solve_extension near end -> (10,0,0), (1,0,0) ({orig}, {ext_d})")

    # project_end: picked point + BothSides + zero length + Angled/FourPoint/Bisector directions
    p1, p2 = nlm.project_end((3.0, 4.0, 0.0), (0.0, 0.0, 1.0), (9.0, 8.0, 5.0),
                             is_point=True, both_sides=True)
    check(near3(p1, (3.0, 4.0, -5.0)) and near3(p2, (3.0, 4.0, 5.0)),
          f"project_end picked + BothSides -> (3,4,-5)-(3,4,5) ({p1}, {p2})")
    p1, p2 = nlm.project_end((1.0, 2.0, 0.0), (0.0, 0.0, 1.0), (7.0, 9.0, -3.0), is_point=True)
    check(near3(p1, (1, 2, 0)) and near3(p2, (1, 2, -3)), f"project_end Vertical picked end ({p1}, {p2})")
    p1, p2 = nlm.project_end((0.0, 0.0, 0.0), (0.0, 1.0, 0.0), 3.0, is_point=False)
    check(near3(p1, (0, 0, 0)) and near3(p2, (0, 3, 0)), f"project_end Angled typed length ({p1}, {p2})")
    p1, p2 = nlm.project_end((1.0, 2.0, 0.0), (1.0, 0.0, 0.0), (7.0, 5.0, 0.0), is_point=True)
    check(near3(p1, (1, 2, 0)) and near3(p2, (7, 2, 0)), f"project_end FourPoint picked end ({p1}, {p2})")
    s2 = math.sqrt(0.5)
    p1, p2 = nlm.project_end((0.0, 0.0, 0.0), (s2, s2, 0.0), (3.0, 3.0, 0.0), is_point=True)
    check(near3(p1, (0, 0, 0)) and near3(p2, (3, 3, 0)), f"project_end Bisector picked end ({p1}, {p2})")
    check(nlm.project_end((0, 0, 0), (0, 0, 1), 0.0, is_point=False) == "zero",
          "project_end zero length returns 'zero'")

    # PointOnCurve: Perpendicular 3D pick and Tangent typed length
    p1, p2 = nlm.solve_point_on_curve(
        nlm.KIND_PERPENDICULAR, (2, 0, 0), (1, 0, 0), (0, 0, 1), (1, 0, 0), (0, 0, 0),
        (5, 0, 4), is_point=True, both_sides=False,
    )
    check(near3(p1, (2, 0, 0)) and near3(p2, (2, 0, 4)),
          f"solve_point_on_curve Perpendicular 3D pick -> (2,0,0)-(2,0,4) ({p1}, {p2})")
    p1, p2 = nlm.solve_point_on_curve(
        nlm.KIND_TANGENT, (2, 0, 0), (1, 0, 0), (0, 0, 1), (1, 0, 0), (0, 0, 0),
        3.0, is_point=False, both_sides=True,
    )
    check(near3(p1, (-1, 0, 0)) and near3(p2, (5, 0, 0)),
          f"solve_point_on_curve Tangent BothSides -> (-1,0,0)-(5,0,0) ({p1}, {p2})")

    def _nurbs_ellipse_desc(cx, cy, a, b):
        hp = math.pi / 2.0
        w = math.sqrt(0.5)
        knots = [0.0, 0.0, hp, hp, math.pi, math.pi, 3.0 * hp, 3.0 * hp, math.tau, math.tau]
        cvs = [
            cx + a, cy, 0.0, 1.0,
            (cx + a) * w, (cy + b) * w, 0.0, w,
            cx, cy + b, 0.0, 1.0,
            (cx - a) * w, (cy + b) * w, 0.0, w,
            cx - a, cy, 0.0, 1.0,
            (cx - a) * w, (cy - b) * w, 0.0, w,
            cx, cy - b, 0.0, 1.0,
            (cx + a) * w, (cy - b) * w, 0.0, w,
            cx + a, cy, 0.0, 1.0,
        ]
        return (nlm.CURVE_NURBS_CLOSED, [3.0, 1.0, float(len(knots)), 9.0, *knots, *cvs])

    # 2Curves: circles (analytic) + exact NURBS + refusal
    c1_desc = (nlm.CURVE_ARC, [0, 0, 0, 1, 0, 0, 0, 1, 0, 2, 0, math.tau, 1])
    c2_desc = (nlm.CURVE_ARC, [10, 0, 0, 1, 0, 0, 0, 1, 0, 2, 0, math.tau, 1])
    res_t = nlm.solve_2curves(
        nlm.KIND_TANGENT, c1_desc, c2_desc, (0.3, 2.0, 0.0), (9.7, 2.0, 0.0), (0, 0, 1)
    )
    check(res_t is not None and near3(res_t[0], (0, 2, 0)) and near3(res_t[1], (10, 2, 0)),
          f"solve_2curves Tangent equal circles -> (0,2,0)-(10,2,0) ({res_t})")

    res_p = nlm.solve_2curves(
        nlm.KIND_PERPENDICULAR, c1_desc, c2_desc, (2.0, 0.2, 0.0), (8.0, 0.2, 0.0), (0, 0, 1)
    )
    check(res_p is not None and near3(res_p[0], (2, 0, 0)) and near3(res_p[1], (8, 0, 0)),
          f"solve_2curves Perpendicular equal circles -> (2,0,0)-(8,0,0) ({res_p})")

    # Exact open NURBS: two parallel straight records y=0 and y=6 (order 2, two CVs)
    def _nurbs_line_desc(y):
        return (nlm.CURVE_NURBS_OPEN,
                [2.0, 0.0, 2.0, 2.0, 0.0, 10.0, 0.0, y, 0.0, 1.0, 10.0, y, 0.0, 1.0])

    res_h = nlm.solve_2curves(
        nlm.KIND_PERPENDICULAR,
        _nurbs_line_desc(0.0),
        _nurbs_line_desc(6.0),
        (4.0, 0.1, 0.0),
        (4.5, 5.9, 0.0),
        (0, 0, 1),
    )
    check(res_h is not None and near3(res_h[0], (4, 0, 0)) and near3(res_h[1], (4, 6, 0)),
          f"solve_2curves Perpendicular parallel open NURBS lines -> (4,0,0)-(4,6,0) ({res_h})")

    # Concentric circles: no tangent
    c_outer = (nlm.CURVE_ARC, [0, 0, 0, 1, 0, 0, 0, 1, 0, 5, 0, math.tau, 1])
    check(nlm.solve_2curves(
        nlm.KIND_TANGENT, c1_desc, c_outer, (0, 2, 0), (0, 5, 0), (0, 0, 1)
    ) is None, "solve_2curves Tangent concentric circles returns None")

    # Closed-curve seam regressions (pick on/near angle=0 or the NURBS seam)
    c2_off = (nlm.CURVE_ARC, [10, 0.5, 0, 1, 0, 0, 0, 1, 0, 2, 0, math.tau, 1])
    res_seam_p = nlm.solve_2curves(
        nlm.KIND_PERPENDICULAR, c1_desc, c2_off, (2.0, 0.0, 0.0), (8.0, 0.5, 0.0), (0, 0, 1)
    )
    d_ctr = math.hypot(10.0, 0.5)
    ux, uy = 10.0 / d_ctr, 0.5 / d_ctr
    check(res_seam_p is not None
          and near3(res_seam_p[0], (2.0 * ux, 2.0 * uy, 0.0))
          and near3(res_seam_p[1], (10.0 - 2.0 * ux, 0.5 - 2.0 * uy, 0.0)),
          f"solve_2curves Perpendicular across circle seam -> exact ({res_seam_p})")

    res_ell = nlm.solve_2curves(
        nlm.KIND_PERPENDICULAR,
        _nurbs_ellipse_desc(0.0, 0.0, 4.0, 2.0),
        c2_desc,
        (3.9, 0.1, 0.0),
        (8.0, 0.1, 0.0),
        (0, 0, 1),
    )
    check(res_ell is not None
          and near3(res_ell[0], (4.0, 0.0, 0.0), tol=1e-7)
          and near3(res_ell[1], (8.0, 0.0, 0.0), tol=1e-7),
          f"solve_2curves Perpendicular across closed NURBS ellipse seam ({res_ell})")

    c2_y = (nlm.CURVE_ARC, [0, 10, 0, 1, 0, 0, 0, 1, 0, 2, 0, math.tau, 1])
    res_seam_t = nlm.solve_2curves(
        nlm.KIND_TANGENT, c1_desc, c2_y, (2.0, 1e-7, 0.0), (2.0, 10.0 - 1e-7, 0.0), (0, 0, 1)
    )
    check(res_seam_t is not None
          and near3(res_seam_t[0], (2.0, 0.0, 0.0))
          and near3(res_seam_t[1], (2.0, 10.0, 0.0)),
          f"solve_2curves Tangent across angle=0 seam on both circles ({res_seam_t})")

    # Exact rational NURBS ellipses (a=4, b=2 at (0,0,0) and (10,4,0)):
    # independently known closed-form upper external tangent:
    #   P1 = (-16/sqrt(41), 10/sqrt(41), 0)
    #   P2 = (10 - 16/sqrt(41), 4 + 10/sqrt(41), 0)
    e1_desc = _nurbs_ellipse_desc(0.0, 0.0, 4.0, 2.0)
    e2_desc = _nurbs_ellipse_desc(10.0, 4.0, 4.0, 2.0)
    s41 = math.sqrt(41.0)
    exp_p1 = (-16.0 / s41, 10.0 / s41, 0.0)
    exp_p2 = (10.0 - 16.0 / s41, 4.0 + 10.0 / s41, 0.0)
    res_nurbs_t = nlm.solve_2curves(
        nlm.KIND_TANGENT, e1_desc, e2_desc, (-2.0, 1.8, 0.0), (8.0, 5.8, 0.0), (0, 0, 1)
    )
    if res_nurbs_t is not None:
        np1, np2 = res_nurbs_t
        v_dir = (np2[0] - np1[0], np2[1] - np1[1], np2[2] - np1[2])
        vn = math.sqrt(sum(c * c for c in v_dir))
        u_dir = tuple(c / vn for c in v_dir)
        e_dir = (10.0 / math.hypot(10.0, 4.0), 4.0 / math.hypot(10.0, 4.0), 0.0)
        sin_err = abs(u_dir[0] * e_dir[1] - u_dir[1] * e_dir[0])
        deg_err = math.degrees(math.asin(min(1.0, sin_err)))
        eq1 = abs((np1[0] / 4.0) ** 2 + (np1[1] / 2.0) ** 2 - 1.0)
        eq2 = abs(((np2[0] - 10.0) / 4.0) ** 2 + ((np2[1] - 4.0) / 2.0) ** 2 - 1.0)
    else:
        np1 = np2 = None
        deg_err = eq1 = eq2 = float("inf")
    check(res_nurbs_t is not None
          and near3(np1, exp_p1, tol=1e-11)
          and near3(np2, exp_p2, tol=1e-11)
          and eq1 < 1e-12 and eq2 < 1e-12 and deg_err < 1e-9,
          f"solve_2curves Tangent exact NURBS ellipses (<1e-11 pos, <1e-9 deg; "
          f"eq={eq1:.2e}/{eq2:.2e}, deg={deg_err:.2e})")

    res_nurbs_p = nlm.solve_2curves(
        nlm.KIND_PERPENDICULAR, e1_desc, c2_desc, (3.9, 0.1, 0.0), (8.0, 0.1, 0.0), (0, 0, 1)
    )
    check(res_nurbs_p is not None
          and near3(res_nurbs_p[0], (4.0, 0.0, 0.0), tol=1e-11)
          and near3(res_nurbs_p[1], (8.0, 0.0, 0.0), tol=1e-11),
          f"solve_2curves Perpendicular exact NURBS ellipse + circle (<1e-11) ({res_nurbs_p})")

    # PointToCurve (Issue #400): Tangent & Perpendicular from a fixed point to a curve
    res_p2c_ell = nlm.solve_point_to_curve(
        nlm.KIND_TANGENT, (8.0, 0.0, 0.0), e1_desc, (2.0, 1.7, 0.0), (0.0, 0.0, 1.0)
    )
    check(res_p2c_ell is not None
          and near3(res_p2c_ell[0], (8.0, 0.0, 0.0), tol=1e-12)
          and near3(res_p2c_ell[1], (2.0, math.sqrt(3.0), 0.0), tol=1e-12),
          f"solve_point_to_curve Tangent exact NURBS ellipse (<1e-12) ({res_p2c_ell})")

    parabola_desc = (
        nlm.CURVE_NURBS_OPEN,
        [3.0, 0.0, 4.0, 3.0, 0.0, 0.0, 1.0, 1.0, -2.0, 4.0, 0.0, 1.0, 0.0, -4.0, 0.0, 1.0, 2.0, 4.0, 0.0, 1.0],
    )
    res_p2c_parab = nlm.solve_point_to_curve(
        nlm.KIND_PERPENDICULAR, (0.0, 2.0, 0.0), parabola_desc, (1.2, 1.5, 0.0), (0.0, 0.0, 1.0)
    )
    check(res_p2c_parab is not None
          and near3(res_p2c_parab[0], (0.0, 2.0, 0.0), tol=1e-12)
          and near3(res_p2c_parab[1], (math.sqrt(1.5), 1.5, 0.0), tol=1e-12),
          f"solve_point_to_curve Perpendicular NURBS parabola (<1e-12) ({res_p2c_parab})")

    circle_r5_nurbs = _nurbs_ellipse_desc(10.0, 0.0, 5.0, 5.0)
    s109 = math.sqrt(109.0)
    res_p2c_circ = nlm.solve_point_to_curve(
        nlm.KIND_PERPENDICULAR, (0.0, 3.0, 0.0), circle_r5_nurbs, (5.0, 1.0, 0.0), (0.0, 0.0, 1.0)
    )
    check(res_p2c_circ is not None
          and near3(res_p2c_circ[0], (0.0, 3.0, 0.0), tol=1e-12)
          and near3(res_p2c_circ[1], (10.0 - 50.0 / s109, 15.0 / s109, 0.0), tol=1e-12),
          f"solve_point_to_curve Perpendicular rational NURBS circle (<1e-12) ({res_p2c_circ})")

    check(nlm.solve_point_to_curve(
        nlm.KIND_TANGENT, (10.0, 0.0, 0.0), circle_r5_nurbs, (5.0, 1.0, 0.0), (0.0, 0.0, 1.0)
    ) is None, "solve_point_to_curve Tangent from circle center returns None")

    check(nlm.solve_point_to_curve(
        nlm.KIND_PERPENDICULAR,
        (2.0, -4.0, 0.0),
        (nlm.CURVE_LINE, [-5.0, -4.0, 0.0, 5.0, -4.0, 0.0]),
        (2.0, -4.0, 0.0),
        (0.0, 0.0, 1.0),
    ) == "zero", "solve_point_to_curve zero-length solution returns 'zero'")

    # Missing library refusal (no Python fallback)
    old_env = os.environ.get("NARWHAL_PURE_CORE")
    try:
        os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "nonexistent_pure_core_lib.dll")
        raised = False
        try:
            nlm.reload_binding()
        except nlm.NativeLineModesError:
            raised = True
        check(raised, "missing pure_core library raises NativeLineModesError (no fallback)")
    finally:
        if old_env is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = old_env
        nlm.reload_binding()

    # -----------------------------------------------------------------------
    # Part 2: Isolated LineCmd integration with lightweight mock geometry
    # -----------------------------------------------------------------------
    print("\n-- Part 2: Isolated LineCmd integration (mock rhino3dm) --")

    class _P3:
        def __init__(self, x, y, z):
            self.X, self.Y, self.Z = float(x), float(y), float(z)

    class _V3(_P3):
        pass

    class _Interval:
        def __init__(self, t0, t1):
            self.T0, self.T1 = float(t0), float(t1)

    class _Plane:
        def __init__(self, origin=(0, 0, 0), xaxis=(1, 0, 0), yaxis=(0, 1, 0)):
            self.Origin = _P3(*origin)
            self.XAxis = _V3(*xaxis)
            self.YAxis = _V3(*yaxis)

    class _Curve:
        pass

    class _Surface:
        pass

    class _Brep:
        pass

    class _LineCurve(_Curve):
        def __init__(self, a, b):
            self._a = tuple(float(c) for c in a)
            self._b = tuple(float(c) for c in b)
            self.PointAtStart = _P3(*self._a)
            self.PointAtEnd = _P3(*self._b)
            d = tuple(self._b[i] - self._a[i] for i in range(3))
            n = math.sqrt(sum(c * c for c in d)) or 1.0
            self._t = tuple(c / n for c in d)
            self.TangentAtStart = _V3(*self._t)
            self.TangentAtEnd = _V3(*self._t)
            self.IsClosed = False
            self.Domain = _Interval(0.0, n)

        def IsLinear(self):
            return True

        def TryGetCircle(self):
            return None

        def TryGetArc(self):
            return None

        def PointAt(self, t):
            s = max(0.0, min(self.Domain.T1, float(t)))
            return _P3(*(self._a[i] + self._t[i] * s for i in range(3)))

        def TangentAt(self, _t):
            return _V3(*self._t)

        def CurvatureAt(self, _t):
            return _V3(0.0, 0.0, 0.0)

        def GetBoundingBox(self):
            return types.SimpleNamespace(
                Min=_P3(min(self._a[0], self._b[0]),
                        min(self._a[1], self._b[1]),
                        min(self._a[2], self._b[2])),
                Max=_P3(max(self._a[0], self._b[0]),
                        max(self._a[1], self._b[1]),
                        max(self._a[2], self._b[2])),
            )

    class _CircleObj:
        def __init__(self, center, radius):
            self.Center = _P3(*center)
            self.Radius = float(radius)
            self.Plane = _Plane(center)
            self.IsValid = True

    class _CircleCurve(_Curve):
        def __init__(self, center, radius):
            self._c = tuple(float(v) for v in center)
            self._r = float(radius)
            self.IsClosed = True
            self.Domain = _Interval(0.0, math.tau)
            self.PointAtStart = self.PointAt(0.0)
            self.PointAtEnd = self.PointAt(math.tau)
            self.TangentAtStart = self.TangentAt(0.0)
            self.TangentAtEnd = self.TangentAt(math.tau)

        def IsLinear(self):
            return False

        def TryGetCircle(self):
            return _CircleObj(self._c, self._r)

        def TryGetArc(self):
            return None

        def PointAt(self, t):
            return _P3(self._c[0] + self._r * math.cos(t),
                       self._c[1] + self._r * math.sin(t),
                       self._c[2])

        def TangentAt(self, t):
            return _V3(-math.sin(t), math.cos(t), 0.0)

        def CurvatureAt(self, t):
            return _V3(-math.cos(t) / self._r, -math.sin(t) / self._r, 0.0)

        def GetBoundingBox(self):
            return types.SimpleNamespace(
                Min=_P3(self._c[0] - self._r, self._c[1] - self._r, self._c[2]),
                Max=_P3(self._c[0] + self._r, self._c[1] + self._r, self._c[2]),
            )

    class _MockPlaneSurface(_Surface):
        def __init__(self, z=0.0):
            self._z = float(z)
            self.OrientationIsReversed = False

        def NormalAt(self, _u, _v):
            return _V3(0.0, 0.0, 1.0)

        def GetBoundingBox(self):
            return types.SimpleNamespace(Min=_P3(0.0, 0.0, self._z), Max=_P3(10.0, 10.0, self._z))

    mock_r3 = types.ModuleType("rhino3dm")
    mock_r3.Point3d = _P3
    mock_r3.Vector3d = _V3
    mock_r3.Curve = _Curve
    mock_r3.Surface = _Surface
    mock_r3.Brep = _Brep
    mock_r3.LineCurve = _LineCurve
    mock_r3.ObjectMode = types.SimpleNamespace(Normal=0, Hidden=1)
    sys.modules["rhino3dm"] = mock_r3

    mock_bridge = types.ModuleType("narwhal3d.bridge")
    mock_bridge.make_line = lambda a, b: _LineCurve(a, b)
    mock_bridge._kernel = lambda: None
    mock_bridge._occt = lambda: None
    sys.modules["narwhal3d.bridge"] = mock_bridge
    setattr(_pkg, "bridge", mock_bridge)

    mock_nearest = types.ModuleType("narwhal3d.nearest")

    def _mock_cp_curve(curve, pt):
        if isinstance(curve, _LineCurve):
            a = curve._a
            d = curve._t
            s = max(0.0, min(curve.Domain.T1, sum((pt[i] - a[i]) * d[i] for i in range(3))))
            q = tuple(a[i] + d[i] * s for i in range(3))
            return types.SimpleNamespace(t=s, point=q, distance=math.dist(q, pt))
        if isinstance(curve, _CircleCurve):
            ang = math.atan2(pt[1] - curve._c[1], pt[0] - curve._c[0]) % math.tau
            p = curve.PointAt(ang)
            q = (p.X, p.Y, p.Z)
            return types.SimpleNamespace(t=ang, point=q, distance=math.dist(q, pt))
        raise ValueError("unsupported mock curve")

    def _mock_cp_surface(srf, pt):
        q = (float(pt[0]), float(pt[1]), srf._z)
        return types.SimpleNamespace(u=q[0], v=q[1], point=q, distance=math.dist(q, pt))

    mock_nearest.closest_point_on_curve = _mock_cp_curve
    mock_nearest.distance_to_curve = lambda c, p: _mock_cp_curve(c, p).distance
    mock_nearest.closest_point_on_surface = _mock_cp_surface
    sys.modules["narwhal3d.nearest"] = mock_nearest
    setattr(_pkg, "nearest", mock_nearest)

    # Stub modules imported at top-level by commands.py
    for stub_name in (
        "narwhal3d.model",
        "narwhal3d.selection_state",
        "narwhal3d.native_command",
        "narwhal3d.native_document_adapter",
        "narwhal3d.native_coords",
        "narwhal3d.native_unit_ops",
        "narwhal3d.native_calc",
    ):
        if stub_name not in sys.modules:
            m = types.ModuleType(stub_name)
            sys.modules[stub_name] = m
            setattr(_pkg, stub_name.split(".")[-1], m)

    cplane_mod = _load_direct("narwhal3d.cplane", "narwhal3d/cplane.py")
    setattr(_pkg, "cplane", cplane_mod)
    opts_mod = _load_direct("narwhal3d.options", "narwhal3d/options.py")
    setattr(_pkg, "options", opts_mod)

    # Minimal LineCmd test harness using the real LineCmd class methods directly
    # (avoids importing heavy bpy/rhino3dm-dependent commands.py top-level symbols).
    import ast

    src = (ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8")
    check("_solve_on_curve" not in src, "_solve_on_curve twin is deleted from narwhal3d/commands.py")
    tree = ast.parse(src, filename="narwhal3d/commands.py")
    line_nodes = [
        node for node in tree.body
        if (isinstance(node, ast.Assign)
            and any(isinstance(t, ast.Name) and t.id == "_CURVE_PICK_FRACTION"
                    for t in node.targets))
        or (isinstance(node, (ast.FunctionDef, ast.ClassDef))
            and node.name in (
                "_is_visible_object", "_pick_tolerance", "_curve_near",
                "LineCmd",
            ))
    ]
    ns = {
        "__name__": "narwhal3d._line_modes_harness",
        "__package__": "narwhal3d",
        "math": math,
        "r3": mock_r3,
        "cplane": cplane_mod,
        "bridge": mock_bridge,
        "opts": opts_mod,
        "POINT": "POINT",
        "DISTANCE": "DISTANCE",
        "NUMBER": "NUMBER",
        "NarwhalContext": object,
        "_document_tolerance": lambda _ctx: 0.01,
        "_sub3": lambda a, b: (a[0] - b[0], a[1] - b[1], a[2] - b[2]),
        "parse_number": lambda s: float(s),
        "parse_point": lambda s, _pl, _lp=None: tuple(float(x) for x in s.split(",")),
    }

    class _BaseCommand:
        name = ""
        steps = ()
        options = ()

        def __init__(self):
            self.args = []
            self.step_index = 0
            self.opt = {o.name: o.default for o in self.options if o.default is not None}
            self.steps = list(self.steps)
            self.options = tuple(self.options)

        def _active_cplane(self, ctx):
            return ctx.active_cplane() or cplane_mod.WORLD_TOP

        def _last_point(self):
            return self.args[-1] if self.args and isinstance(self.args[-1], tuple) else None

        def on_mode(self, name, _ctx):
            return f"{self.name}: the {name} option is not implemented yet", False

        def on_option_set(self, option, value, _ctx):
            self.opt[option.name] = value
            return f"{option.name}={value}", False

        def feed(self, text, ctx):
            ctx.begin_undo(self.name)
            try:
                raw = text.strip()
                if "=" in raw:
                    k, v = raw.split("=", 1)
                    for o in self.options:
                        if o.name.lower() == k.lower():
                            return self.on_option_set(o, v.lower() in ("yes", "true", "1"), ctx)
                for o in self.options:
                    if o.name.lower() == raw.lower() and o.kind == opts_mod.MODE:
                        return self.on_mode(o.name, ctx)
                _, kind = self.steps[self.step_index]
                if kind == "POINT":
                    self.args.append(tuple(float(x) for x in raw.split(",")))
                elif kind == "DISTANCE":
                    self.args.append(self._parse_distance(raw, ctx))
                elif kind == "NUMBER":
                    self.args.append(float(raw))
                self.step_index += 1
                if self.step_index >= len(self.steps):
                    return self.execute(ctx)
                return None, False
            finally:
                ctx.end_undo()

    ns["Command"] = _BaseCommand
    mod_ast = ast.Module(body=line_nodes, type_ignores=[])
    ast.fix_missing_locations(mod_ast)
    exec(compile(mod_ast, "narwhal3d/commands.py", "exec"), ns)
    LineCmd = ns["LineCmd"]

    class _MockCtx:
        def __init__(self, geoms, attrs_list=None):
            objs = []
            for idx, g in enumerate(geoms):
                a = attrs_list[idx] if attrs_list is not None else types.SimpleNamespace(
                    Visible=True, Mode=mock_r3.ObjectMode.Normal
                )
                objs.append(types.SimpleNamespace(Geometry=g, Attributes=a))
            self.model = types.SimpleNamespace(
                file=types.SimpleNamespace(Objects=objs)
            )
            self.added = []
            self.undo_commits = 0
            self._depth = 0

        def active_cplane(self):
            return cplane_mod.WORLD_TOP

        def begin_undo(self, _label):
            self._depth += 1

        def end_undo(self):
            self._depth -= 1
            if self._depth == 0:
                self.undo_commits += 1

        def add_geometry(self, geom, name):
            self.added.append(geom)
            return f"{name}{len(self.added)}", f"{name}{len(self.added)}"

    def _run_cmd(inputs, geoms, attrs_list=None):
        ctx = _MockCtx(geoms, attrs_list=attrs_list)
        cmd = LineCmd()
        msg, done = None, False
        for line in inputs:
            if done:
                break
            msg, done = cmd.feed(line, ctx)
        return ctx, msg, done

    def _ends(g):
        return (
            (g.PointAtStart.X, g.PointAtStart.Y, g.PointAtStart.Z),
            (g.PointAtEnd.X, g.PointAtEnd.Y, g.PointAtEnd.Z),
        )

    # Normal on surface
    ctx, msg, done = _run_cmd(["Normal", "3,4,0.2", "5"], [_MockPlaneSurface(0.0)])
    p1, p2 = _ends(ctx.added[0])
    check(done and len(ctx.added) == 1 and near3(p1, (3, 4, 0)) and near3(p2, (3, 4, 5)),
          f"LineCmd Normal surface: (3,4,0)-(3,4,5) ({msg})")

    # Extension on open line
    ctx, msg, done = _run_cmd(["Extension", "9.6,0,0", "4"], [_LineCurve((0, 0, 0), (10, 0, 0))])
    p1, p2 = _ends(ctx.added[0])
    check(done and len(ctx.added) == 1 and near3(p1, (10, 0, 0)) and near3(p2, (14, 0, 0)),
          f"LineCmd Extension end: (10,0,0)-(14,0,0) ({msg})")

    # Perpendicular -> PointOnCurve
    ctx, msg, done = _run_cmd(
        ["Perpendicular", "PointOnCurve", "4,0.2,0", "6,3,0"],
        [_LineCurve((0, 0, 0), (10, 0, 0))],
    )
    p1, p2 = _ends(ctx.added[0])
    check(done and len(ctx.added) == 1 and near3(p1, (4, 0, 0)) and near3(p2, (4, 3, 0)),
          f"LineCmd Perpendicular PointOnCurve: (4,0,0)-(4,3,0) ({msg})")

    # Tangent -> 2Curves
    ctx, msg, done = _run_cmd(
        ["Tangent", "2Curves", "0.2,2,0", "9.8,2,0"],
        [_CircleCurve((0, 0, 0), 2.0), _CircleCurve((10, 0, 0), 2.0)],
    )
    p1, p2 = _ends(ctx.added[0])
    check(done and len(ctx.added) == 1 and near3(p1, (0, 2, 0)) and near3(p2, (10, 2, 0)),
          f"LineCmd Tangent 2Curves: (0,2,0)-(10,2,0) ({msg})")

    # Perpendicular -> 2Curves
    ctx, msg, done = _run_cmd(
        ["Perpendicular", "2Curves", "2,0.2,0", "8,0.2,0"],
        [_CircleCurve((0, 0, 0), 2.0), _CircleCurve((10, 0, 0), 2.0)],
    )
    p1, p2 = _ends(ctx.added[0])
    check(done and len(ctx.added) == 1 and near3(p1, (2, 0, 0)) and near3(p2, (8, 0, 0)),
          f"LineCmd Perpendicular 2Curves: (2,0,0)-(8,0,0) ({msg})")

    # Hidden curves (Visible=False and ObjectMode.Hidden) and out-of-tolerance picks refused
    hidden_vis = types.SimpleNamespace(Visible=False, Mode=mock_r3.ObjectMode.Normal)
    hidden_mode = types.SimpleNamespace(Visible=True, Mode=mock_r3.ObjectMode.Hidden)
    for label, attrs in (("Visible=False", hidden_vis), ("ObjectMode.Hidden", hidden_mode)):
        ctx, msg, done = _run_cmd(
            ["Extension", "9.6,0,0", "4"], [_LineCurve((0, 0, 0), (10, 0, 0))], [attrs]
        )
        check(done and not ctx.added and "pick tolerance" in (msg or ""),
              f"LineCmd Extension skips hidden curve ({label}): {msg!r}")
        ctx, msg, done = _run_cmd(
            ["Perpendicular", "PointOnCurve", "4,0.1,0", "4,3,0"],
            [_LineCurve((0, 0, 0), (10, 0, 0))], [attrs]
        )
        check(done and not ctx.added and "pick tolerance" in (msg or ""),
              f"LineCmd PointOnCurve skips hidden curve ({label}): {msg!r}")
        ctx, msg, done = _run_cmd(
            ["Tangent", "2Curves", "0.2,2,0", "9.8,2,0"],
            [_CircleCurve((0, 0, 0), 2.0), _CircleCurve((10, 0, 0), 2.0)],
            [attrs, attrs],
        )
        check(done and not ctx.added and "pick tolerance" in (msg or ""),
              f"LineCmd 2Curves skips hidden curves ({label}): {msg!r}")
        ctx, msg, done = _run_cmd(
            ["Normal", "3,0.1,0", "5"], [_LineCurve((0, 0, 0), (10, 0, 0))], [attrs]
        )
        check(done and not ctx.added and "pick tolerance" in (msg or ""),
              f"LineCmd Normal skips hidden curve ({label}): {msg!r}")

    # Out-of-tolerance picks refused across Extension, PointOnCurve, 2Curves, Normal
    for label, inputs, geoms in (
        ("Extension", ["Extension", "100,100,0", "4"], [_LineCurve((0, 0, 0), (10, 0, 0))]),
        ("PointOnCurve", ["Perpendicular", "PointOnCurve", "100,100,0", "100,103,0"],
         [_LineCurve((0, 0, 0), (10, 0, 0))]),
        ("2Curves", ["Tangent", "2Curves", "100,100,0", "110,100,0"],
         [_CircleCurve((0, 0, 0), 2.0), _CircleCurve((10, 0, 0), 2.0)]),
        ("Normal", ["Normal", "100,100,0", "5"], [_LineCurve((0, 0, 0), (10, 0, 0))]),
    ):
        ctx, msg, done = _run_cmd(inputs, geoms)
        check(done and not ctx.added and "pick tolerance" in (msg or ""),
              f"LineCmd {label} refuses out-of-tolerance pick: {msg!r}")

    # Vertical, Angled, FourPoint, Bisector mode policy retired from Python LineCmd into command_core (#219)
    check(set(LineCmd._MODE_STEPS) == {"Normal", "Extension"},
          f"LineCmd._MODE_STEPS keeps only host curve/surface modes ({set(LineCmd._MODE_STEPS)})")
    for retired in ("on_option_set", "_sync_middle_prompt", "_normal"):
        check(retired not in LineCmd.__dict__,
              f"retired Python method LineCmd.{retired} is absent")

    # Perpendicular / Tangent -> Point routed through Rust point_to_curve_v1
    ctx, msg, done = _run_cmd(
        ["Perpendicular", "2,2,0", "3,-4,0"],
        [_LineCurve((-5, -4, 0), (5, -4, 0))],
    )
    p1, p2 = _ends(ctx.added[0])
    check(done and len(ctx.added) == 1 and near3(p1, (2, 2, 0)) and near3(p2, (2, -4, 0)),
          f"LineCmd Perpendicular Point to line: (2,2,0)-(2,-4,0) ({msg})")

    ctx, msg, done = _run_cmd(
        ["BothSides=Yes", "Perpendicular", "Point", "2,2,0", "3,-4,0"],
        [_LineCurve((-5, -4, 0), (5, -4, 0))],
    )
    p1, p2 = _ends(ctx.added[0])
    check(done and len(ctx.added) == 1 and near3(p1, (2, 8, 0)) and near3(p2, (2, -4, 0)),
          f"LineCmd BothSides Perpendicular Point: (2,8,0)-(2,-4,0) ({msg})")

    ctx, msg, done = _run_cmd(
        ["Tangent", "10,0,0", "5,1,0"],
        [_CircleCurve((10, 0, 0), 5.0)],
    )
    check(done and not ctx.added and msg == "Line: no tangent point on that curve near the pick",
          f"LineCmd Tangent Point from circle center refused ({msg!r})")

    # Rational/non-rational NURBS through LineCmd -> pack_curve -> solve_point_to_curve
    class _NurbsMockCurve(_Curve):
        def __init__(self, order, rational, knots, cvs, closed, closest_fn):
            self.Order = order
            self.IsRational = rational
            self.IsClosed = closed
            # rhino3dm's NurbsCurveKnotList: nurbs_data.arrays reads it through ToList().
            self.Knots = type("_KnotList", (list,), {"ToList": lambda self: list(self)})(knots)
            self.Points = [types.SimpleNamespace(X=c[0], Y=c[1], Z=c[2], W=c[3]) for c in cvs]
            self._closest_fn = closest_fn

        def IsLinear(self):
            return False

        def TryGetCircle(self):
            return None

        def TryGetArc(self):
            return None

        def GetBoundingBox(self):
            xs = [p.X / p.W for p in self.Points]
            ys = [p.Y / p.W for p in self.Points]
            zs = [p.Z / p.W for p in self.Points]
            return types.SimpleNamespace(
                Min=_P3(min(xs), min(ys), min(zs)),
                Max=_P3(max(xs), max(ys), max(zs)),
            )

    def _mock_nurbs_cp(curve, pt):
        if isinstance(curve, _NurbsMockCurve):
            q, dist_val = curve._closest_fn(pt)
            return types.SimpleNamespace(t=0.0, point=q, distance=dist_val)
        return _mock_cp_curve(curve, pt)

    mock_nearest.closest_point_on_curve = _mock_nurbs_cp
    mock_nearest.distance_to_curve = lambda c, p: _mock_nurbs_cp(c, p).distance

    def _nurbs_ellipse_obj(cx, cy, a, b):
        hp = math.pi / 2.0
        w = math.sqrt(0.5)
        knots = [0.0, 0.0, hp, hp, math.pi, math.pi, 3.0 * hp, 3.0 * hp, math.tau, math.tau]
        cvs = [
            (cx + a, cy, 0.0, 1.0),
            ((cx + a) * w, (cy + b) * w, 0.0, w),
            (cx, cy + b, 0.0, 1.0),
            ((cx - a) * w, (cy + b) * w, 0.0, w),
            (cx - a, cy, 0.0, 1.0),
            ((cx - a) * w, (cy - b) * w, 0.0, w),
            (cx, cy - b, 0.0, 1.0),
            ((cx + a) * w, (cy - b) * w, 0.0, w),
            (cx + a, cy, 0.0, 1.0),
        ]
        return _NurbsMockCurve(3, True, knots, cvs, True, lambda pt: ((2.0, 1.7, 0.0), 0.1))

    ctx, msg, done = _run_cmd(
        ["Tangent", "8,0,0", "2,1.7,0"],
        [_nurbs_ellipse_obj(0.0, 0.0, 4.0, 2.0)],
    )
    p1, p2 = _ends(ctx.added[0])
    check(done and len(ctx.added) == 1
          and near3(p1, (8.0, 0.0, 0.0), tol=1e-12)
          and near3(p2, (2.0, math.sqrt(3.0), 0.0), tol=1e-12),
          f"LineCmd Tangent Point NURBS ellipse (<1e-12): ({p1}, {p2})")

    circle_nurbs_obj = _NurbsMockCurve(
        3, True,
        [0.0, 0.0, math.pi / 2.0, math.pi / 2.0, math.pi, math.pi, 1.5 * math.pi, 1.5 * math.pi, math.tau, math.tau],
        [
            (15.0, 0.0, 0.0, 1.0),
            (15.0 * math.sqrt(0.5), 5.0 * math.sqrt(0.5), 0.0, math.sqrt(0.5)),
            (10.0, 5.0, 0.0, 1.0),
            (5.0 * math.sqrt(0.5), 5.0 * math.sqrt(0.5), 0.0, math.sqrt(0.5)),
            (5.0, 0.0, 0.0, 1.0),
            (5.0 * math.sqrt(0.5), -5.0 * math.sqrt(0.5), 0.0, math.sqrt(0.5)),
            (10.0, -5.0, 0.0, 1.0),
            (15.0 * math.sqrt(0.5), -5.0 * math.sqrt(0.5), 0.0, math.sqrt(0.5)),
            (15.0, 0.0, 0.0, 1.0),
        ],
        True,
        lambda pt: ((5.0, 1.0, 0.0), 0.1),
    )
    ctx, msg, done = _run_cmd(
        ["Perpendicular", "0,3,0", "5,1,0"],
        [circle_nurbs_obj],
    )
    p1, p2 = _ends(ctx.added[0])
    check(done and len(ctx.added) == 1
          and near3(p1, (0.0, 3.0, 0.0), tol=1e-12)
          and near3(p2, (10.0 - 50.0 / s109, 15.0 / s109, 0.0), tol=1e-12),
          f"LineCmd Perpendicular Point rational NURBS circle (<1e-12): ({p1}, {p2})")

    mock_nearest.closest_point_on_curve = _mock_cp_curve
    mock_nearest.distance_to_curve = lambda c, p: _mock_cp_curve(c, p).distance

finally:
    # Cleanly restore BOTH sys.modules AND narwhal3d package attributes
    for key in list(sys.modules.keys()):
        if key not in _saved_modules:
            del sys.modules[key]
    for key, val in _saved_modules.items():
        sys.modules[key] = val
    if _had_pkg:
        _pkg.__dict__.clear()
        _pkg.__dict__.update(_saved_pkg_attrs)

failed = [label for ok, label in checks if not ok]
print(f"\n{len(checks) - len(failed)}/{len(checks)} passed")
raise SystemExit(1 if failed else 0)
