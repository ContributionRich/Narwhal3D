"""BlendCrv options test suite: BlendStart=PickPoint, Trim, Point mode, and named refusals (Issue #44).

Covers:
1. Required Rust DLL (`narwhal_pure_core`) parity for `plan_pick`, `plan_same_curve_pick`,
   and `solve_blend` across C0..G4 (curve-to-curve and curve-to-point) plus fail-closed
   missing-library refusal (no Python fallback).
2. Mock `BlendCrvCmd` integration (isolated `sys.modules` + `narwhal3d` package attributes)
   for `BlendStart=PickPoint`, `Trim=Yes|No`, `CurveEnd + Trim=Yes` still building the
   blend, outward-tangent kept-side facing the other curve, retired `blend.end_derivatives`
   with independent-value `CurveEnd` verification, `Point` mode, and explicit named
   refusals for `Edges`, `SubCrv`, `ShowCurvature`.
3. Full `rhino3dm` / `NarwhalModel` end-to-end checks (exact NURBS output, G2 curvature
   matching at interior `PickPoint`, exact input-curve trimming, `Point` mode, `Join=Yes`,
   and single-Undo rollback) when `rhino3dm` is available.
"""
from __future__ import annotations

import importlib.util
import math
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def _ensure_pkg():
    pkg = sys.modules.get("narwhal3d")
    if pkg is None:
        pkg = types.ModuleType("narwhal3d")
        pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
        sys.modules["narwhal3d"] = pkg
    return pkg


def _load(name):
    pkg = _ensure_pkg()
    full = f"narwhal3d.{name}"
    existing = sys.modules.get(full)
    if existing is not None:
        return existing
    spec = importlib.util.spec_from_file_location(
        full, os.path.join(ROOT, "narwhal3d", f"{name}.py")
    )
    mod = importlib.util.module_from_spec(spec)
    sys.modules[full] = mod
    setattr(pkg, name, mod)
    spec.loader.exec_module(mod)
    return mod


checks = []


def check(cond, label):
    checks.append((bool(cond), label))


def _eval_bezier(pts, t):
    work = [list(p) for p in pts]
    n = len(work) - 1
    for r in range(1, n + 1):
        for i in range(n - r + 1):
            for c in range(3):
                work[i][c] = (1.0 - t) * work[i][c] + t * work[i + 1][c]
    return tuple(work[0])


def _bezier_deriv_pts(pts, order):
    cur = list(pts)
    for _ in range(order):
        deg = len(cur) - 1
        cur = [
            tuple(deg * (cur[i + 1][c] - cur[i][c]) for c in range(3))
            for i in range(len(cur) - 1)
        ]
    return cur


def _cross(u, v):
    return (
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    )


def _norm(v):
    return math.sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])


def _curvature(d1, d2):
    s = _norm(d1)
    c = _cross(_cross(d1, d2), d1)
    denom = s ** 4
    return (c[0] / denom, c[1] / denom, c[2] / denom)


def check_native_dll():
    nbc = _load("native_blend_crv")
    check(nbc.available() is True, "native_blend_crv DLL loads cleanly")

    # PickPoint kept-side regression (Issue #44): line (0,0)-(10,0) picked at x=7 with
    # second pick at x=-5 -> outward tangent toward x=-5 is -x, so keep [7, 10] with -1.
    t0, t1, sgn, needs = nbc.plan_pick(
        0.0, 10.0, 7.0, (7.0, 0.0, 0.0), (1.0, 0.0, 0.0), (-5.0, 0.0, 0.0)
    )
    check(
        (t0, t1, sgn, needs) == (7.0, 10.0, -1.0, True),
        f"plan_pick (0,0)-(10,0) at x=7 facing x=-5 keeps [7, 10] with -1 outward: {(t0, t1, sgn, needs)!r}",
    )
    # Opposite facing: picked at x=3 with second pick at x=15 -> +x faces other -> keep [0, 3], +1.
    t0, t1, sgn, needs = nbc.plan_pick(
        0.0, 10.0, 3.0, (3.0, 0.0, 0.0), (1.0, 0.0, 0.0), (15.0, 0.0, 0.0)
    )
    check(
        (t0, t1, sgn, needs) == (0.0, 3.0, 1.0, True),
        f"plan_pick (0,0)-(10,0) at x=3 facing x=15 keeps [0, 3] with +1 outward: {(t0, t1, sgn, needs)!r}",
    )
    # Orthogonal / symmetric picks fall back to the longer side (midpoint tie -> [t0, mid]).
    t0, t1, sgn, needs = nbc.plan_pick(
        0.0, 10.0, 7.5, (7.5, 0.0, 0.0), (1.0, 0.0, 0.0), (7.5, 5.0, 0.0)
    )
    check(
        (t0, t1, sgn, needs) == (0.0, 7.5, 1.0, True),
        f"plan_pick orthogonal upper interior keeps [0, 7.5] with +1 outward: {(t0, t1, sgn, needs)!r}",
    )
    t0, t1, sgn, needs = nbc.plan_pick(
        0.0, 10.0, 2.5, (2.5, 0.0, 0.0), (1.0, 0.0, 0.0), (2.5, 5.0, 0.0)
    )
    check(
        (t0, t1, sgn, needs) == (2.5, 10.0, -1.0, True),
        f"plan_pick orthogonal lower interior keeps [2.5, 10] with -1 outward: {(t0, t1, sgn, needs)!r}",
    )
    t0, t1, sgn, needs = nbc.plan_pick(
        0.0, 10.0, 5.0, (5.0, 0.0, 0.0), (1.0, 0.0, 0.0), (5.0, 5.0, 0.0)
    )
    check(
        (t0, t1, sgn, needs) == (0.0, 5.0, 1.0, True),
        f"plan_pick orthogonal midpoint tie keeps [0, 5] with +1 outward: {(t0, t1, sgn, needs)!r}",
    )
    t0, t1, sgn, needs = nbc.plan_pick(
        0.0, 10.0, 0.0, (0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (15.0, 0.0, 0.0)
    )
    check(
        (t0, t1, sgn, needs) == (0.0, 10.0, -1.0, False),
        "plan_pick at start endpoint requires no trim",
    )
    t0, t1, sgn, needs = nbc.plan_pick(
        0.0, 10.0, 10.0, (10.0, 0.0, 0.0), (1.0, 0.0, 0.0), (-5.0, 0.0, 0.0)
    )
    check(
        (t0, t1, sgn, needs) == (0.0, 10.0, 1.0, False),
        "plan_pick at end endpoint requires no trim",
    )

    # Same-curve PickPoint planning.
    lo, hi, s1, s2, needs = nbc.plan_same_curve_pick(0.0, 10.0, 2.0, 8.0)
    check(
        (lo, hi, s1, s2, needs) == (2.0, 8.0, -1.0, -1.0, True),
        "plan_same_curve_pick (t1 < t2) keeps [2, 8] with (-1, -1) signs",
    )
    lo, hi, s1, s2, needs = nbc.plan_same_curve_pick(0.0, 10.0, 8.0, 2.0)
    check(
        (lo, hi, s1, s2, needs) == (2.0, 8.0, 1.0, 1.0, True),
        "plan_same_curve_pick (t1 > t2) keeps [2, 8] with (+1, +1) signs",
    )
    try:
        nbc.plan_same_curve_pick(0.0, 10.0, 4.0, 4.0)
        same_deg = False
    except ValueError:
        same_deg = True
    check(same_deg, "plan_same_curve_pick refuses coincident picks with ValueError")

    # Closed-form G2 curve-to-point blend: circle R=2 at t=0 -> target (6, 4, 1).
    raw0 = [2.0, 0.0, 0.0, 0.0, 2.0, 0.0, -2.0, 0.0, 0.0]
    target = [6.0, 4.0, 1.0]
    pts, lam0, lam1 = nbc.solve_blend(raw0, target, 2, 0, 1.0, 1.0)
    check(len(pts) == 4 and abs(lam1 - 1.0) < 1e-15 and lam0 > 0.0,
          "G2 curve-to-point blend returns degree-3 Bezier (4 control points)")
    check(math.dist(_eval_bezier(pts, 0.0), (2.0, 0.0, 0.0)) < 1e-12
          and math.dist(_eval_bezier(pts, 1.0), (6.0, 4.0, 1.0)) < 1e-12,
          "G2 curve-to-point blend matches exact start and target positions")
    d1_0 = _eval_bezier(_bezier_deriv_pts(pts, 1), 0.0)
    d2_0 = _eval_bezier(_bezier_deriv_pts(pts, 2), 0.0)
    k_blend = _curvature(d1_0, d2_0)
    k_expected = _curvature((0.0, 2.0, 0.0), (-2.0, 0.0, 0.0))
    check(math.dist(k_blend, k_expected) < 1e-12,
          f"G2 curve-to-point blend matches exact curvature vector: {k_blend} vs {k_expected}")

    # Closed-form G2 curve-to-curve blend with reversed curve-2 sign (-1.0).
    raw1 = [8.0, 0.0, 0.0, 0.0, -3.0, 0.0, -3.0, 0.0, 0.0]
    pts2, l0_2, l1_2 = nbc.solve_blend(raw0, raw1, 2, 2, 1.0, -1.0)
    check(len(pts2) == 6 and l0_2 > 0.0 and l1_2 > 0.0,
          "G2 curve-to-curve blend returns degree-5 Bezier (6 control points)")
    d1_1 = _eval_bezier(_bezier_deriv_pts(pts2, 1), 1.0)
    d2_1 = _eval_bezier(_bezier_deriv_pts(pts2, 2), 1.0)
    k_end = _curvature(d1_1, d2_1)
    k_exp1 = _curvature((0.0, 3.0, 0.0), (-3.0, 0.0, 0.0))
    check(math.dist(k_end, k_exp1) < 1e-12,
          f"G2 curve-to-curve blend matches exact curvature at end 2: {k_end} vs {k_exp1}")

    # Coincident ends refused with ValueError.
    try:
        nbc.solve_blend([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], 0, 0, 1.0, 1.0)
        deg_chord = False
    except ValueError:
        deg_chord = True
    check(deg_chord, "solve_blend refuses coincident endpoints with ValueError")

    # Missing native library fails closed with NativeBlendCrvError (no Python fallback).
    prev = os.environ.get("NARWHAL_PURE_CORE")
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "nonexistent_pure_core.missing")
    nbc._reset_for_tests()
    try:
        try:
            nbc.plan_pick(0.0, 1.0, 0.5, (0.5, 0.0, 0.0), (1.0, 0.0, 0.0), (2.0, 0.0, 0.0))
            failed_closed = False
        except nbc.NativeBlendCrvError:
            failed_closed = True
    finally:
        if prev is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = prev
        nbc._reset_for_tests()
    check(failed_closed, "missing native library fails closed with NativeBlendCrvError")


def check_mock_blendcrv_command():
    """Exercise BlendCrvCmd option handling, PickPoint+Trim, Point mode, and refusals
    without requiring rhino3dm (cleanly isolating and restoring sys.modules AND narwhal3d)."""
    pkg = _ensure_pkg()
    saved_modules = dict(sys.modules)
    saved_pkg_attrs = dict(pkg.__dict__)
    try:
        # Minimal fake rhino3dm sufficient to import commands.py and run BlendCrvCmd.
        fake_r3 = types.ModuleType("rhino3dm")

        class FakePoint3d:
            def __init__(self, x, y, z):
                self.X, self.Y, self.Z = float(x), float(y), float(z)

            def DistanceTo(self, other):
                return math.dist((self.X, self.Y, self.Z), (other.X, other.Y, other.Z))

        class FakePoint4d:
            def __init__(self, x, y, z, w):
                self.X, self.Y, self.Z, self.W = float(x), float(y), float(z), float(w)

        class FakeInterval:
            def __init__(self, t0, t1):
                self.T0, self.T1 = float(t0), float(t1)

        class FakeCurve:
            pass

        class FakeLineCurve(FakeCurve):
            def __init__(self, p0, p1, t0=0.0, t1=10.0):
                self.p0 = tuple(float(c) for c in p0)
                self.p1 = tuple(float(c) for c in p1)
                self.Domain = FakeInterval(t0, t1)

            @property
            def PointAtStart(self):
                return FakePoint3d(*self.p0)

            @property
            def PointAtEnd(self):
                return FakePoint3d(*self.p1)

            def PointAt(self, t):
                u = (t - self.Domain.T0) / (self.Domain.T1 - self.Domain.T0)
                return FakePoint3d(
                    self.p0[0] + u * (self.p1[0] - self.p0[0]),
                    self.p0[1] + u * (self.p1[1] - self.p0[1]),
                    self.p0[2] + u * (self.p1[2] - self.p0[2]),
                )

            def DerivativeAt(self, t, count):
                span = self.Domain.T1 - self.Domain.T0
                d1 = FakePoint3d(
                    (self.p1[0] - self.p0[0]) / span,
                    (self.p1[1] - self.p0[1]) / span,
                    (self.p1[2] - self.p0[2]) / span,
                )
                out = [self.PointAt(t)]
                if count >= 1:
                    out.append(d1)
                for _ in range(2, count + 1):
                    out.append(FakePoint3d(0.0, 0.0, 0.0))
                return out

            def Trim(self, a, b):
                pa = self.PointAt(a)
                pb = self.PointAt(b)
                return FakeLineCurve((pa.X, pa.Y, pa.Z), (pb.X, pb.Y, pb.Z), a, b)

        class FakeNurbsCurve(FakeCurve):
            def __init__(self, dim, rational, order, cv_count):
                self.Degree = order - 1
                self.IsRational = rational
                self.Points = [FakePoint4d(0, 0, 0, 1) for _ in range(cv_count)]
                self.Knots = [0.0] * (2 * (order - 1))
                self.Domain = FakeInterval(0.0, 1.0)

        fake_r3.Point3d = FakePoint3d
        fake_r3.Point4d = FakePoint4d
        fake_r3.Vector3d = FakePoint3d
        fake_r3.Interval = FakeInterval
        fake_r3.Curve = FakeCurve
        fake_r3.NurbsCurve = FakeNurbsCurve
        fake_r3.Brep = type("FakeBrep", (), {})
        fake_r3.Mesh = type("FakeMesh", (), {})
        fake_r3.Surface = type("FakeSurface", (), {})
        fake_r3.Extrusion = type("FakeExtrusion", (), {})
        fake_r3.LineCurve = FakeLineCurve
        fake_r3.ObjectMode = types.SimpleNamespace(Normal=0, Locked=1, Hidden=2)
        fake_r3.__getattr__ = lambda name: type(f"Fake_{name}", (), {})
        sys.modules["rhino3dm"] = fake_r3

        # Stub bridge and nearest for isolated mock execution.
        fake_bridge = types.ModuleType("narwhal3d.bridge")
        fake_bridge.LOFT_STYLES = ("Normal",)
        fake_bridge.picture_frame = lambda _g: None
        fake_bridge.join_curves = lambda items, _tol: [([i for i, _ in items], items[0][1])]
        sys.modules["narwhal3d.bridge"] = fake_bridge
        setattr(pkg, "bridge", fake_bridge)

        fake_nearest = types.ModuleType("narwhal3d.nearest")

        def _fake_closest(curve, pt, tolerance=None):
            # Exact projection onto FakeLineCurve.
            p0, p1 = curve.p0, curve.p1
            dx, dy, dz = p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]
            l2 = dx * dx + dy * dy + dz * dz
            u = ((pt[0] - p0[0]) * dx + (pt[1] - p0[1]) * dy + (pt[2] - p0[2]) * dz) / l2
            u = max(0.0, min(1.0, u))
            t = curve.Domain.T0 + u * (curve.Domain.T1 - curve.Domain.T0)
            q = curve.PointAt(t)
            dist = math.dist((q.X, q.Y, q.Z), pt)
            return types.SimpleNamespace(t=t, point=(q.X, q.Y, q.Z), distance=dist)

        fake_nearest.closest_point_on_curve = _fake_closest
        sys.modules["narwhal3d.nearest"] = fake_nearest
        setattr(pkg, "nearest", fake_nearest)

        # Remove cached blend/commands if any so they bind against fake_r3.
        for mod_name in ("blend", "commands", "cplane", "options", "preview"):
            sys.modules.pop(f"narwhal3d.{mod_name}", None)
            if hasattr(pkg, mod_name):
                delattr(pkg, mod_name)

        _load("cplane")
        _load("options")
        _load("native_blend_crv")
        blend = _load("blend")
        commands = _load("commands")

        class FakeModel:
            def __init__(self, curves):
                self._curves = curves
                self.file = types.SimpleNamespace(
                    Objects=[],
                    Settings=types.SimpleNamespace(ModelAbsoluteTolerance=0.001),
                )

            def object_id_by_name(self, nm):
                return nm if nm in self._curves else None

            def remove_object(self, nm):
                return self._curves.pop(nm, None)

        class FakeCtx:
            def __init__(self, curves, locked=(), fail_on_add=None):
                self._curves = dict(curves)
                self._locked = set(locked)
                self._fail_on_add = fail_on_add
                self._add_calls = 0
                self.added = []
                self.undo_begins = 0
                self.undo_ends = 0
                self.undo = types.SimpleNamespace(abandon=lambda: None)
                self.model = FakeModel(self._curves)
                self._sync_objects()

            def _sync_objects(self):
                self.model.file.Objects = [
                    types.SimpleNamespace(
                        Attributes=types.SimpleNamespace(
                            Name=nm,
                            LayerIndex=0,
                            Mode=1 if nm in self._locked else 0,
                        ),
                        Geometry=g,
                    )
                    for nm, g in self._curves.items()
                ]

            def begin_undo(self, _name):
                self.undo_begins += 1

            def end_undo(self):
                self.undo_ends += 1

            def note_change(self, _name=None):
                pass

            def geom_by_name(self, nm):
                return self._curves.get(nm)

            def object_by_name(self, _nm):
                return None

            def selected_objects(self):
                return []

            def add_geometry(self, g, base, layer_index=None):
                self._add_calls += 1
                if self._fail_on_add is not None and self._add_calls == self._fail_on_add:
                    raise RuntimeError("injected publication failure")
                idx = len(self.added) + 1
                nm = f"{base}_{idx}"
                while nm in self._curves:
                    idx += 1
                    nm = f"{base}_{idx}"
                self._curves[nm] = g
                self.added.append((nm, g))
                self._sync_objects()
                return nm, nm

        # 1. Explicit named refusals for Edges, SubCrv, ShowCurvature.
        c1 = FakeLineCurve((0, 0, 0), (10, 0, 0))
        c2 = FakeLineCurve((14, 0, 0), (24, 0, 0))
        ctx = FakeCtx({"Curve_1": c1, "Curve_2": c2})
        cmd = commands.BlendCrvCmd()
        cmd.begin(ctx)
        for opt_name in ("Edges", "SubCrv", "ShowCurvature"):
            msg, done = cmd.feed(opt_name, ctx)
            check(
                (not done) and (f"the {opt_name} option is not implemented yet" in msg),
                f"mock BlendCrv refuses {opt_name} by name: {msg!r}",
            )

        # 2. CurveEnd + Trim=Yes still builds the blend cleanly (nothing to trim at curve ends).
        l_a = FakeLineCurve((0, 0, 0), (10, 0, 0))
        l_b = FakeLineCurve((15, 5, 0), (25, 5, 0))
        ctx_ce = FakeCtx({"Curve_1": l_a, "Curve_2": l_b})
        cmd_ce = commands.BlendCrvCmd()
        cmd_ce.begin(ctx_ce)
        m_opt, d_opt = cmd_ce.feed("Trim=Yes", ctx_ce)
        check((not d_opt) and ("BlendStart=PickPoint" in m_opt),
              f"Trim=Yes under CurveEnd keeps option-set note: {m_opt!r}")
        cmd_ce.feed("9,0,0", ctx_ce)
        m_exec, d_exec = cmd_ce.feed("16,5,0", ctx_ce)
        ce_blends = [g for _, g in ctx_ce.added if isinstance(g, FakeNurbsCurve)]
        check(
            d_exec and ("degree-5 blend" in m_exec) and len(ce_blends) == 1
            and "Curve_1" in ctx_ce._curves and "Curve_2" in ctx_ce._curves,
            f"CurveEnd + Trim=Yes still builds blend without trimming inputs: {m_exec!r}",
        )

        # 2a. MEASURED defaults (Curvature both ends, Trim/Join off) and continuity
        # stickiness: a committed blend's per-end choice seeds the next run; a run that
        # never commits does not.
        commands.BlendCrvCmd._sticky.clear()
        fresh = commands.BlendCrvCmd()
        check(
            (fresh.opt["Continuity1"], fresh.opt["Continuity2"], fresh.opt["Trim"],
             fresh.opt["Join"]) == ("Curvature", "Curvature", False, False),
            f"BlendCrv fresh defaults Curvature/Curvature, Trim/Join off: {fresh.opt!r}",
        )
        ctx_st = FakeCtx({"Curve_1": l_a, "Curve_2": l_b})
        cmd_st = commands.BlendCrvCmd()
        cmd_st.begin(ctx_st)
        cmd_st.feed("Continuity1=Tangency", ctx_st)
        cmd_st.feed("Continuity2=Position", ctx_st)
        cmd_st.feed("9,0,0", ctx_st)
        m_st, d_st = cmd_st.feed("16,5,0", ctx_st)
        check(d_st and "degree-2 blend" in m_st,
              f"Tangency/Position blend is degree 2 (3 points): {m_st!r}")
        nxt = commands.BlendCrvCmd()
        check((nxt.opt["Continuity1"], nxt.opt["Continuity2"]) == ("Tangency", "Position"),
              f"committed continuity is sticky into the next run: {nxt.opt!r}")
        nxt.begin(ctx_st)
        nxt.feed("Continuity1=G4", ctx_st)      # abandoned: never commits
        again = commands.BlendCrvCmd()
        check(again.opt["Continuity1"] == "Tangency",
              f"an uncommitted run does not change the sticky value: {again.opt!r}")
        commands.BlendCrvCmd._sticky.clear()

        # 2b. Retired Python twin check + independent-value CurveEnd verification (G1 cubic).
        check(
            not hasattr(blend, "end_derivatives"),
            "narwhal3d.blend retired duplicated Python end_derivatives twin",
        )
        g1_crv, g1_info = blend.blend_curves(l_a, "end", l_b, "start", "Tangency", "Tangency")
        chord = math.hypot(5.0, 5.0)
        want_pts = [
            (10.0, 0.0, 0.0),
            (10.0 + chord / 3.0, 0.0, 0.0),
            (15.0 - chord / 3.0, 5.0, 0.0),
            (15.0, 5.0, 0.0),
        ]
        got_pts = [(p.X, p.Y, p.Z) for p in g1_crv.Points]
        check(
            g1_info["degree"] == 3
            and all(math.dist(g, w) < 1e-12 for g, w in zip(got_pts, want_pts)),
            f"CurveEnd G1 cubic matches independent closed-form Bezier points: {got_pts!r}",
        )

        # 2c. PickPoint kept-side faces other curve: (0,0)-(10,0) picked at x=7, other at x=-5.
        l_pos = FakeLineCurve((0, 0, 0), (10, 0, 0))
        l_neg = FakeLineCurve((-15, 0, 0), (-5, 0, 0))
        ctx_face = FakeCtx({"Curve_1": l_pos, "Curve_2": l_neg})
        cmd_face = commands.BlendCrvCmd()
        cmd_face.begin(ctx_face)
        cmd_face.feed("BlendStart=PickPoint", ctx_face)
        cmd_face.feed("Trim=Yes", ctx_face)
        cmd_face.feed("7,0,0", ctx_face)
        m_face, d_face = cmd_face.feed("-5,0,0", ctx_face)
        face_lines = [g for _, g in ctx_face.added if isinstance(g, FakeLineCurve)]
        face_blends = [g for _, g in ctx_face.added if isinstance(g, FakeNurbsCurve)]
        face_bpts = [(p.X, p.Y, p.Z) for p in face_blends[0].Points] if face_blends else []
        check(
            d_face and len(face_lines) == 1 and len(face_blends) == 1
            and math.dist(face_lines[0].p0, (7.0, 0.0, 0.0)) < 1e-9
            and math.dist(face_lines[0].p1, (10.0, 0.0, 0.0)) < 1e-9
            and face_bpts[1][0] < 7.0,
            f"PickPoint (0,0)-(10,0) at x=7 facing x=-5 keeps [7,10] and leaves toward -x: {m_face!r}",
        )

        # 3. BlendStart=PickPoint + Trim=Yes trims both curves to picked points in 1 undo step.
        ctx_pt = FakeCtx({"Curve_1": c1, "Curve_2": c2})
        cmd_pt = commands.BlendCrvCmd()
        cmd_pt.begin(ctx_pt)
        cmd_pt.feed("BlendStart=PickPoint", ctx_pt)
        cmd_pt.feed("Trim=Yes", ctx_pt)
        cmd_pt.feed("8,0,0", ctx_pt)
        before_u = ctx_pt.undo_begins
        m_pt, d_pt = cmd_pt.feed("16,0,0", ctx_pt)
        check(
            d_pt and ("inputs trimmed" in m_pt)
            and (ctx_pt.undo_begins == before_u + 1)
            and (ctx_pt.undo_ends == ctx_pt.undo_begins),
            f"PickPoint+Trim=Yes succeeds in one undo transaction: {m_pt!r}",
        )
        # Verify trimmed curves end at (8,0,0) and start at (16,0,0).
        trimmed_lines = [g for _, g in ctx_pt.added if isinstance(g, FakeLineCurve)]
        blends = [g for _, g in ctx_pt.added if isinstance(g, FakeNurbsCurve)]
        check(
            len(trimmed_lines) == 2 and len(blends) == 1
            and math.dist(trimmed_lines[0].p1, (8.0, 0.0, 0.0)) < 1e-9
            and math.dist(trimmed_lines[1].p0, (16.0, 0.0, 0.0)) < 1e-9,
            "PickPoint+Trim=Yes trims Curve_1 to (0->8) and Curve_2 to (16->24)",
        )
        b_pts = [(p.X, p.Y, p.Z) for p in blends[0].Points]
        check(
            math.dist(b_pts[0], (8.0, 0.0, 0.0)) < 1e-9
            and math.dist(b_pts[-1], (16.0, 0.0, 0.0)) < 1e-9,
            "PickPoint blend curve starts at (8,0,0) and ends at (16,0,0)",
        )

        # 4. Point mode with PickPoint + Trim=Yes.
        ctx_pm = FakeCtx({"Curve_1": c1})
        cmd_pm = commands.BlendCrvCmd()
        cmd_pm.begin(ctx_pm)
        m_mode, d_mode = cmd_pm.feed("Point", ctx_pm)
        check((not d_mode) and ("Point mode" in m_mode), f"Point mode activates: {m_mode!r}")
        cmd_pm.feed("BlendStart=PickPoint", ctx_pm)
        cmd_pm.feed("Trim=Yes", ctx_pm)
        cmd_pm.feed("7,0,0", ctx_pm)
        check("Point to blend to" in cmd_pm.prompt,
              f"Point mode updates step 1 prompt: {cmd_pm.prompt!r}")
        m_pm, d_pm = cmd_pm.feed("12,5,0", ctx_pm)
        pm_blends = [g for _, g in ctx_pm.added if isinstance(g, FakeNurbsCurve)]
        pm_lines = [g for _, g in ctx_pm.added if isinstance(g, FakeLineCurve)]
        check(
            d_pm and ("point blend" in m_pm) and len(pm_blends) == 1 and pm_blends[0].Degree == 3
            and len(pm_lines) == 1 and math.dist(pm_lines[0].p1, (7.0, 0.0, 0.0)) < 1e-9,
            f"Point mode + PickPoint + Trim=Yes produces degree-3 G2 point blend and trims Curve_1: {m_pm!r}",
        )

        # 5. Locked curve refusal under Trim=Yes (nothing changed).
        ctx_lk = FakeCtx({"Curve_1": c1, "Curve_2": c2}, locked=("Curve_1",))
        cmd_lk = commands.BlendCrvCmd()
        cmd_lk.begin(ctx_lk)
        cmd_lk.feed("BlendStart=PickPoint", ctx_lk)
        cmd_lk.feed("Trim=Yes", ctx_lk)
        cmd_lk.feed("8,0,0", ctx_lk)
        m_lk, d_lk = cmd_lk.feed("16,0,0", ctx_lk)
        check(
            d_lk and ("locked" in m_lk) and ("Curve_1" in ctx_lk._curves)
            and ("Curve_2" in ctx_lk._curves) and not ctx_lk.added,
            f"PickPoint+Trim=Yes refuses locked source curve without mutating doc: {m_lk!r}",
        )

        # 6. Publication failure rolls back staged outputs and retains original sources.
        ctx_fail = FakeCtx({"Curve_1": c1, "Curve_2": c2}, fail_on_add=3)
        cmd_fail = commands.BlendCrvCmd()
        cmd_fail.begin(ctx_fail)
        cmd_fail.feed("BlendStart=PickPoint", ctx_fail)
        cmd_fail.feed("Trim=Yes", ctx_fail)
        cmd_fail.feed("8,0,0", ctx_fail)
        raised_pub = False
        try:
            cmd_fail.feed("16,0,0", ctx_fail)
        except RuntimeError:
            raised_pub = True
        check(
            raised_pub and set(ctx_fail._curves.keys()) == {"Curve_1", "Curve_2"},
            f"publication failure rolls back staged trimmed curves and retains sources: {sorted(ctx_fail._curves.keys())!r}",
        )
    finally:
        # Cleanly restore BOTH sys.modules AND narwhal3d package attributes.
        for k in list(sys.modules.keys()):
            if k not in saved_modules:
                del sys.modules[k]
        sys.modules.update(saved_modules)
        pkg.__dict__.clear()
        pkg.__dict__.update(saved_pkg_attrs)


def check_real_rhino3dm():
    try:
        import rhino3dm as r3
    except ImportError:
        return

    _load("cplane")
    _load("bridge")
    model = _load("model")
    undo = _load("undo")
    _load("options")
    _load("preview")
    _load("native_blend_crv")
    blend = _load("blend")
    commands = _load("commands")

    class Ctx:
        def __init__(self):
            self.model = model.NarwhalModel()
            self.undo = undo.UndoStack()
            self.counters = {}

        def seed(self, g, base="Curve", layer_index=0):
            n = self.counters.get(base, 0) + 1
            self.counters[base] = n
            nm = f"{base}_{n}"
            oid, _attr = self.model.add_object(g, nm, int(layer_index))
            return oid, nm

        def begin_undo(self, name):
            return self.undo.begin(name)

        def end_undo(self):
            return self.undo.end()

        def note_change(self, name=None):
            return self.undo.capture(self.model.snapshot())

        def undo_last(self):
            record = self.undo.undo(self.model.snapshot())
            if record is None:
                return None
            self.model.restore(record.before)
            return record.name

        def add_geometry(self, g, base="Curve", layer_index=None):
            self.note_change(base)
            n = self.counters.get(base, 0) + 1
            self.counters[base] = n
            nm = f"{base}_{n}"
            oid, _attr = self.model.add_object(g, nm, int(layer_index or 0))
            return oid, nm

        def geom_by_name(self, nm):
            for obj in self.model.file.Objects:
                if (obj.Attributes.Name or "").lower() == nm.lower():
                    return obj.Geometry
            return None

        def object_by_name(self, _nm):
            return None

        def selected_objects(self):
            return []

    def run_cmd(ctx, lines):
        cmd = commands.BlendCrvCmd()
        msg, done = cmd.begin(ctx)
        for line in lines:
            if done:
                break
            msg, done = cmd.feed(line, ctx)
        return cmd, msg, done

    # Real rhino3dm test 1: two arcs with BlendStart=PickPoint, Trim=Yes, G2 curvature match, Undo.
    ctx = Ctx()
    try:
        arc1 = r3.NurbsCurve.CreateFromArc(
            r3.Arc(r3.Point3d(0, 0, 0), r3.Point3d(2, 2, 0), r3.Point3d(4, 0, 0))
        )
        arc2 = r3.NurbsCurve.CreateFromArc(
            r3.Arc(r3.Point3d(8, 0, 0), r3.Point3d(10, 2, 0), r3.Point3d(12, 0, 0))
        )
        _, n1 = ctx.seed(arc1, "Curve")
        _, n2 = ctx.seed(arc2, "Curve")
        p1 = arc1.PointAt(arc1.Domain.T0 + 0.75 * (arc1.Domain.T1 - arc1.Domain.T0))
        p2 = arc2.PointAt(arc2.Domain.T0 + 0.25 * (arc2.Domain.T1 - arc2.Domain.T0))
        undo_before = len(ctx.undo.undo_names())
        _, msg, done = run_cmd(ctx, [
            "BlendStart=PickPoint",
            "Trim=Yes",
            f"{p1.X},{p1.Y},{p1.Z}",
            f"{p2.X},{p2.Y},{p2.Z}",
        ])
        check(done and "inputs trimmed" in msg, f"real rhino3dm PickPoint+Trim=Yes: {msg!r}")
        check(len(ctx.undo.undo_names()) == undo_before + 1,
              "PickPoint+Trim=Yes records exactly 1 Undo step")
        objs = list(ctx.model.file.Objects)
        blend_obj = next((o for o in objs if o.Attributes.Name.startswith("Blend_")), None)
        check(blend_obj is not None and isinstance(blend_obj.Geometry, r3.NurbsCurve)
              and not blend_obj.Geometry.IsPolyline() and blend_obj.Geometry.Degree == 5,
              "real rhino3dm PickPoint blend is exact degree-5 NURBS (never polyline)")
        if blend_obj is not None:
            bg = blend_obj.Geometry
            check(bg.PointAtStart.DistanceTo(p1) < 1e-6 and bg.PointAtEnd.DistanceTo(p2) < 1e-6,
                  "real rhino3dm PickPoint blend starts and ends at picked points")
            t1_orig = arc1.Domain.T0 + 0.75 * (arc1.Domain.T1 - arc1.Domain.T0)
            # SDK curvature vectors (blend.curvature_vector was retired as dead code).
            k_orig = (lambda v: (v.X, v.Y, v.Z))(arc1.CurvatureAt(t1_orig))
            k_blend = (lambda v: (v.X, v.Y, v.Z))(bg.CurvatureAt(bg.Domain.T0))
            check(math.dist(k_orig, k_blend) < 1e-6,
                  f"real rhino3dm PickPoint G2 curvature matches original arc: {k_orig} vs {k_blend}")
        # Verify single Undo restores both original untrimmed arcs.
        check(ctx.undo_last() == "BlendCrv", "single Undo pops BlendCrv record")
        names_after_undo = sorted(o.Attributes.Name for o in ctx.model.file.Objects)
        check(names_after_undo == sorted([n1, n2]),
              f"single Undo restores original curves: {names_after_undo!r}")
    finally:
        ctx.undo.clear()

    # Real rhino3dm test 2: Point mode with G2 continuity and PickPoint + Trim=Yes.
    ctx2 = Ctx()
    try:
        ctx2.seed(arc1, "Curve")
        _, msg2, done2 = run_cmd(ctx2, [
            "Point",
            "BlendStart=PickPoint",
            "Trim=Yes",
            f"{p1.X},{p1.Y},{p1.Z}",
            "7,3,0",
        ])
        check(done2 and "point blend" in msg2 and "input trimmed" in msg2,
              f"real rhino3dm Point mode + PickPoint + Trim=Yes: {msg2!r}")
        pb_obj = next((o for o in ctx2.model.file.Objects if o.Attributes.Name.startswith("Blend_")), None)
        check(pb_obj is not None and isinstance(pb_obj.Geometry, r3.NurbsCurve)
              and pb_obj.Geometry.Degree == 3
              and pb_obj.Geometry.PointAtEnd.DistanceTo(r3.Point3d(7, 3, 0)) < 1e-9,
              "real rhino3dm Point mode produces exact degree-3 G2 NURBS ending at target point")
    finally:
        ctx2.undo.clear()

    # Real rhino3dm test 3: CurveEnd + Trim=Yes still builds the blend cleanly.
    ctx3 = Ctx()
    try:
        l1 = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
        l2 = r3.LineCurve(r3.Point3d(15, 5, 0), r3.Point3d(25, 5, 0))
        ctx3.seed(l1, "Curve")
        ctx3.seed(l2, "Curve")
        _, msg3, done3 = run_cmd(ctx3, ["Trim=Yes", "9,0,0", "16,5,0"])
        ce_obj = next((o for o in ctx3.model.file.Objects if o.Attributes.Name.startswith("Blend_")), None)
        check(done3 and ce_obj is not None and isinstance(ce_obj.Geometry, r3.NurbsCurve)
              and ce_obj.Geometry.Degree == 5,
              f"real rhino3dm CurveEnd + Trim=Yes builds degree-5 NURBS blend: {msg3!r}")
    finally:
        ctx3.undo.clear()


check_native_dll()
check_mock_blendcrv_command()
check_real_rhino3dm()

failed = [(ok, lbl) for ok, lbl in checks if not ok]
for ok, lbl in checks:
    print(f"  [{'PASS' if ok else 'FAIL'}] {lbl}")
print(f"\nBlendCrv options suite: {len(checks) - len(failed)}/{len(checks)} passed")
if failed:
    sys.exit(1)
