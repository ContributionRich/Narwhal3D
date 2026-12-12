#!/usr/bin/env python3
"""Tests for ChangeDegree curve degree lowering (Issue #508).

Exercises:
1. The real Rust `narwhal_pure_core` C ABI via `narwhal3d.native_curve_degree`
   (runs on both Windows pure-Python and Linux Blender/CI runtimes).
2. End-to-end `ChangeDegreeCmd` in `narwhal3d.commands` with real `rhino3dm`,
   real `NarwhalModel`, real `kernel.master_of`, and single-step Undo when
   `rhino3dm` is available.

Acceptance criteria (Issue #508):
- Degree-5 curve lowered to 3: result is degree 3 with simple interior knots,
  same endpoints (1e-12), and measured max deviation below document tolerance
  on 10,000 samples; command reports deviation.
- Degree-3 curve that is secretly degree 2 (raised earlier) lowered to 2:
  deviation below 1e-10.
- Case that cannot meet a very small tolerance with the knot budget is refused
  by name and the document is unchanged.
- Master-bearing curves stay refused by name.
- One Undo.
"""
from __future__ import annotations

import importlib.util
import math
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

try:
    import rhino3dm as r3
    _HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    _HAVE_RHINO3DM = False

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


def _load(name, rel):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def _ensure_pkg():
    pkg = sys.modules.get("narwhal3d")
    if pkg is None:
        pkg = types.ModuleType("narwhal3d")
        pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
        pkg.__package__ = "narwhal3d"
        sys.modules["narwhal3d"] = pkg
    return pkg


def _simple_interior_knots(knots, degree):
    """Return True iff `knots` is clamped at both ends with strictly simple interior knots."""
    n = len(knots)
    if n < 2 * degree:
        return False
    t0, t1 = knots[0], knots[-1]
    if not (t1 > t0):
        return False
    for i in range(degree):
        if knots[i] != t0 or knots[n - 1 - i] != t1:
            return False
    interior = knots[degree:n - degree]
    grain = (t1 - t0) * 1e-12
    for k in interior:
        if not (t0 + grain < k < t1 - grain):
            return False
    for a, b in zip(interior, interior[1:]):
        if b - a <= grain:
            return False
    return True


def _eval_clamped_bspline(pts, knots, degree, t):
    """Independent de Boor evaluator for a clamped non-rational openNURBS curve."""
    m = len(pts)
    t0, t1 = knots[degree - 1], knots[m - 1]
    t = min(max(t, t0), t1)
    # Full knot vector has one extra copy at each end.
    full = [knots[0]] + list(knots) + [knots[-1]]
    if t >= t1:
        k = m - 1
    else:
        k = degree
        while k < m - 1 and full[k + 1] <= t:
            k += 1
    d = [list(pts[k - degree + j]) for j in range(degree + 1)]
    for r in range(1, degree + 1):
        for j in range(degree, r - 1, -1):
            lo = full[j + k - degree]
            hi = full[j + 1 + k - r]
            a = 0.0 if hi == lo else (t - lo) / (hi - lo)
            d[j] = [(1.0 - a) * d[j - 1][c] + a * d[j][c] for c in range(3)]
    return tuple(d[degree])


def _elevate_bezier_once(pts):
    """Closed-form exact degree elevation of a single-span Bezier curve by 1."""
    p = len(pts) - 1
    out = [pts[0]]
    for i in range(1, p + 1):
        a = i / (p + 1)
        out.append(tuple(a * pts[i - 1][c] + (1.0 - a) * pts[i][c] for c in range(3)))
    out.append(pts[p])
    return out


# ===========================================================================
print("-- 1. Rust native_curve_degree C ABI & fail-closed checks --")
# ===========================================================================
_pkg = _ensure_pkg()
native_curve_degree = _load("narwhal3d.native_curve_degree", "narwhal3d/native_curve_degree.py")
setattr(_pkg, "native_curve_degree", native_curve_degree)

# Genuine 3D degree-5 Bezier curve (not reducible to degree 3 without knot refinement).
DEG5_PTS = [
    (0.0, 0.0, 0.0),
    (1.0, 5.0, -2.0),
    (3.0, -4.0, 4.0),
    (6.0, 6.0, -3.0),
    (8.0, -3.0, 2.5),
    (10.0, 1.0, 0.5),
]
DEG5_KNOTS = [0.0, 0.0, 0.0, 0.0, 0.0, 2.5, 2.5, 2.5, 2.5, 2.5]
DEG5_CVS = [c for p in DEG5_PTS for c in (*p, 1.0)]
TOL = 1e-3

pts3, knots3, dev3 = native_curve_degree.lower_degree_approx_raw(
    6, DEG5_KNOTS, DEG5_CVS, False, 3, TOL
)
check(_simple_interior_knots(knots3, 3), "ABI deg 5->3: clamped with strictly simple interior knots")
check(len(knots3) > 6, "ABI deg 5->3: knot refinement inserted interior knots")
check(dev3 <= TOL, f"ABI deg 5->3: reported max_deviation {dev3:g} <= {TOL:g}")
check(math.dist(pts3[0], DEG5_PTS[0]) < 1e-12, "ABI deg 5->3: start endpoint preserved within 1e-12")
check(math.dist(pts3[-1], DEG5_PTS[-1]) < 1e-12, "ABI deg 5->3: end endpoint preserved within 1e-12")

# Independent 10,000-sample verification via pure Python de Boor.
worst_10k = 0.0
for i in range(10001):
    t = 2.5 * i / 10000.0
    p_orig = _eval_clamped_bspline(DEG5_PTS, DEG5_KNOTS, 5, t)
    p_fit = _eval_clamped_bspline(pts3, knots3, 3, t)
    d = math.dist(p_orig, p_fit)
    if d > worst_10k:
        worst_10k = d
check(worst_10k < TOL, f"ABI deg 5->3: 10,000-sample max deviation {worst_10k:g} < {TOL:g}")

# Secretly degree-2 curve raised to degree 3, lowered back to degree 2: < 1e-10.
QUAD_PTS = [(0.0, 0.0, 0.0), (3.5, 7.2, -1.8), (9.0, 1.0, 4.0)]
CUBIC_PTS = _elevate_bezier_once(QUAD_PTS)
CUBIC_KNOTS = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
CUBIC_CVS = [c for p in CUBIC_PTS for c in (*p, 1.0)]
pts2, knots2, dev2 = native_curve_degree.lower_degree_approx_raw(
    4, CUBIC_KNOTS, CUBIC_CVS, False, 2, 1e-3
)
check(_simple_interior_knots(knots2, 2), "ABI raised-quad 3->2: simple knots")
check(len(knots2) == 4, "ABI raised-quad 3->2: zero extra interior knots needed")
check(dev2 < 1e-10, f"ABI raised-quad 3->2: reported deviation {dev2:g} < 1e-10")

# Impossible tolerance with small knot budget refuses by name.
refused_tol = False
try:
    native_curve_degree.lower_degree_approx_raw(
        6, DEG5_KNOTS, DEG5_CVS, False, 3, 1e-12, max_interior_knots=2
    )
except native_curve_degree.DegreeApproxToleranceError as exc:
    refused_tol = "tolerance" in str(exc).lower() and exc.best_deviation > 1e-12
check(refused_tol, "ABI impossible tolerance + tiny knot budget refuses by name")

# Fail-closed when NARWHAL_PURE_CORE is empty or missing.
prev_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = ""
    native_curve_degree._binding.cache_clear()
    empty_refused = False
    try:
        native_curve_degree.lower_degree_approx_raw(
            6, DEG5_KNOTS, DEG5_CVS, False, 3, TOL
        )
    except RuntimeError:
        empty_refused = True
    check(empty_refused, "ABI fail-closed when NARWHAL_PURE_CORE is empty")
finally:
    if prev_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = prev_env
    native_curve_degree._binding.cache_clear()


# ===========================================================================
# 2. End-to-end ChangeDegreeCmd tests (when rhino3dm is available)
# ===========================================================================
if _HAVE_RHINO3DM:
    print("-- 2. End-to-end ChangeDegreeCmd with rhino3dm, NarwhalModel, kernel, and Undo --")
    _load("narwhal3d.cplane", "narwhal3d/cplane.py")
    bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
    model_mod = _load("narwhal3d.model", "narwhal3d/model.py")
    kernel = _load("narwhal3d.kernel", "narwhal3d/kernel/__init__.py")
    _load("narwhal3d.options", "narwhal3d/options.py")
    commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

    def _dist_pt(a, b):
        return math.sqrt((a.X - b.X) ** 2 + (a.Y - b.Y) ** 2 + (a.Z - b.Z) ** 2)

    def _make_nurbs(pts, knots, degree):
        crv = r3.NurbsCurve(3, False, degree + 1, len(pts))
        for i, (x, y, z) in enumerate(pts):
            crv.Points[i] = r3.Point4d(x, y, z, 1.0)
        for i, k in enumerate(knots):
            crv.Knots[i] = k
        return crv

    class _UndoCtx:
        """Minimal NarwhalContext surface over a real NarwhalModel + snapshot undo."""

        def __init__(self, tolerance=0.001):
            self.model = model_mod.NarwhalModel()
            self.model.file.Settings.ModelAbsoluteTolerance = float(tolerance)
            self._undo_stack = []
            self._open = None

        def add(self, name, geom):
            self.model.add_object(geom, name, 0)

        def geom_by_name(self, name):
            for o in self.model.file.Objects:
                if (o.Attributes.Name or "").lower() == (name or "").lower():
                    return o.Geometry
            return None

        def selected_objects(self):
            return []

        def begin_undo(self, label):
            if self._open is None:
                self._open = {"label": label, "snap": None, "depth": 1}
            else:
                self._open["depth"] += 1

        def note_change(self, label=None):
            if self._open is None:
                self._undo_stack.append((label, self.model.snapshot()))
            elif self._open["snap"] is None:
                self._open["snap"] = self.model.snapshot()

        def end_undo(self):
            if self._open is None:
                return
            self._open["depth"] -= 1
            if self._open["depth"] <= 0:
                rec = self._open
                self._open = None
                if rec["snap"] is not None:
                    self._undo_stack.append((rec["label"], rec["snap"]))

        def undo_once(self):
            if not self._undo_stack:
                return None
            label, snap = self._undo_stack.pop()
            self.model.restore(snap)
            return label

    def _run_changedegree(ctx, obj_name, target_degree):
        cmd = type(commands.COMMANDS["changedegree"])()
        cmd.begin(ctx)
        msg, done = cmd.feed(str(obj_name), ctx)
        if not done:
            msg, done = cmd.feed(str(target_degree), ctx)
        return msg, done

    # 2a. Degree 5 -> 3 on a genuine degree-5 NURBS curve + One Undo
    ctx = _UndoCtx(tolerance=0.001)
    orig5 = _make_nurbs(DEG5_PTS, DEG5_KNOTS, 5)
    orig5_copy = orig5.Duplicate()
    ctx.add("Curve5", orig5)
    msg, done = _run_changedegree(ctx, "Curve5", 3)
    res5 = ctx.geom_by_name("Curve5")
    check(done and res5 is not None, "Cmd deg 5->3: completed and curve present")
    check(int(res5.Degree) == 3, f"Cmd deg 5->3: result degree is 3 (got {res5.Degree})")
    res_knots = list(res5.Knots.ToList())
    check(_simple_interior_knots(res_knots, 3), "Cmd deg 5->3: simple interior knots")
    check(
        _dist_pt(orig5_copy.PointAtStart, res5.PointAtStart) < 1e-12
        and _dist_pt(orig5_copy.PointAtEnd, res5.PointAtEnd) < 1e-12,
        "Cmd deg 5->3: endpoints match within 1e-12",
    )
    dom = orig5_copy.Domain
    max_dev_10k = 0.0
    for i in range(10001):
        t = dom.T0 + (dom.T1 - dom.T0) * i / 10000.0
        d = _dist_pt(orig5_copy.PointAt(t), res5.PointAt(t))
        if d > max_dev_10k:
            max_dev_10k = d
    check(max_dev_10k < 0.001, f"Cmd deg 5->3: 10,000-sample max dev {max_dev_10k:g} < 0.001")
    check(
        "degree 5 -> 3" in msg and "max deviation" in msg and "tolerance" in msg,
        f"Cmd deg 5->3: message reports deviation and tolerance ({msg!r})",
    )
    check(len(ctx._undo_stack) == 1, f"Cmd deg 5->3: exactly 1 undo step (got {len(ctx._undo_stack)})")

    # Undo restores original degree-5 curve.
    undone_label = ctx.undo_once()
    restored = ctx.geom_by_name("Curve5")
    check(
        undone_label == "ChangeDegree"
        and restored is not None
        and int(restored.Degree) == 5
        and len(restored.Points) == len(DEG5_PTS),
        "Cmd deg 5->3: single Undo restores original degree-5 curve",
    )

    # 2b. Degree-3 curve that is secretly degree 2 (raised earlier), lowered to 2: < 1e-10
    ctx2 = _UndoCtx(tolerance=0.001)
    quad = _make_nurbs(QUAD_PTS, [0.0, 0.0, 1.0, 1.0], 2)
    quad_ref = quad.Duplicate()
    ctx2.add("Quad", quad)
    _run_changedegree(ctx2, "Quad", 3)
    raised = ctx2.geom_by_name("Quad")
    check(int(raised.Degree) == 3, "Cmd raised-quad: raised to degree 3 first")
    msg2, _ = _run_changedegree(ctx2, "Quad", 2)
    lowered2 = ctx2.geom_by_name("Quad")
    check(int(lowered2.Degree) == 2, "Cmd raised-quad: lowered back to degree 2")
    dom2 = quad_ref.Domain
    max_dev_quad = max(
        _dist_pt(
            quad_ref.PointAt(dom2.T0 + (dom2.T1 - dom2.T0) * i / 10000.0),
            lowered2.PointAt(dom2.T0 + (dom2.T1 - dom2.T0) * i / 10000.0),
        )
        for i in range(10001)
    )
    check(max_dev_quad < 1e-10, f"Cmd raised-quad 3->2: max dev {max_dev_quad:g} < 1e-10")

    # 2c. Impossible tiny tolerance refused by name, document unchanged, no undo step
    ctx3 = _UndoCtx(tolerance=1e-15)
    orig_tight = _make_nurbs(DEG5_PTS, DEG5_KNOTS, 5)
    before_pts = [(p.X, p.Y, p.Z, p.W) for p in orig_tight.Points]
    ctx3.add("Tight5", orig_tight)
    msg3, _ = _run_changedegree(ctx3, "Tight5", 1)
    after_tight = ctx3.geom_by_name("Tight5")
    after_pts = [(p.X, p.Y, p.Z, p.W) for p in after_tight.Points]
    check(
        "0 objects changed" in msg3 and "tolerance" in msg3.lower(),
        f"Cmd impossible tolerance: refused by name ({msg3!r})",
    )
    check(
        int(after_tight.Degree) == 5 and after_pts == before_pts,
        "Cmd impossible tolerance: document unchanged",
    )
    check(len(ctx3._undo_stack) == 0, "Cmd impossible tolerance: no undo step recorded")

    # 2d. Master-bearing curve stays refused by name
    ctx4 = _UndoCtx(tolerance=0.001)
    circle = bridge.make_circle((0.0, 0.0, 0.0), 5.0)
    if kernel.master_of(circle) is not None:
        ctx4.add("MasterCircle", circle)
        msg4, _ = _run_changedegree(ctx4, "MasterCircle", 1)
        after_c = ctx4.geom_by_name("MasterCircle")
        check(
            "0 objects changed" in msg4 and "analytic master" in msg4,
            f"Cmd master-bearing curve: refused by name ({msg4!r})",
        )
        check(
            int(after_c.Degree) == int(circle.Degree) and kernel.master_of(after_c) is not None,
            "Cmd master-bearing curve: document and master unchanged",
        )
        check(len(ctx4._undo_stack) == 0, "Cmd master-bearing curve: no undo step recorded")
else:
    print("  (skipping rhino3dm ChangeDegreeCmd section: rhino3dm not installed on this host)")

print(f"\n{checks} checks, {len(failures)} failed")
if failures:
    sys.exit(1)
