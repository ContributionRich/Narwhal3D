#!/usr/bin/env python3
"""Host and ctypes boundary tests for ChangeDegree curve degree lowering (Issue #508).

All portable numeric fixtures, independent de Boor evaluation (rational and
non-rational), closed-form Bezier degree elevation, knot-simplicity checks, and
10,000-sample verification loops live in Rust (`native/pure_core/src/curve_degree_approx.rs`).

This suite retains only:
1. Required Rust `narwhal_pure_core` ctypes FFI marshaling, named tolerance refusal,
   input-boundary refusal, and fail-closed checks when `NARWHAL_PURE_CORE` is empty.
2. End-to-end `ChangeDegreeCmd` in `narwhal3d.commands` with real `rhino3dm`,
   real `NarwhalModel`, real `kernel.master_of`, and single-step Undo when
   `rhino3dm` is available.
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


# ===========================================================================
print("-- 1. Rust native_curve_degree C ABI marshaling & fail-closed checks --")
# ===========================================================================
_pkg = _ensure_pkg()
native_curve_degree = _load("narwhal3d.native_curve_degree", "narwhal3d/native_curve_degree.py")
setattr(_pkg, "native_curve_degree", native_curve_degree)

# Minimal degree-5 fixture for ctypes FFI marshaling and named refusal checks;
# full numeric verification (10,000 samples, de Boor, clustered/rational) is in Rust.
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
check(
    len(pts3) >= 4 and len(knots3) == len(pts3) + 2 and dev3 <= TOL,
    f"ABI deg 5->3: ctypes marshaling returned valid counts and dev {dev3:g} <= {TOL:g}",
)

# Impossible tolerance with small knot budget refuses by name.
refused_tol = False
try:
    native_curve_degree.lower_degree_approx_raw(
        6, DEG5_KNOTS, DEG5_CVS, False, 3, 1e-12, max_interior_knots=2
    )
except native_curve_degree.DegreeApproxToleranceError as exc:
    refused_tol = "tolerance" in str(exc).lower() and exc.best_deviation > 1e-12
check(refused_tol, "ABI impossible tolerance + tiny knot budget refuses by name")

# Non-finite tolerance / invalid degree boundary refuses with ValueError.
bad_tol_refused = False
try:
    native_curve_degree.lower_degree_approx_raw(
        6, DEG5_KNOTS, DEG5_CVS, False, 3, float("nan")
    )
except ValueError:
    bad_tol_refused = True
check(bad_tol_refused, "ABI non-finite tolerance refuses with ValueError")

bad_deg_refused = False
try:
    native_curve_degree.lower_degree_approx_raw(
        6, DEG5_KNOTS, DEG5_CVS, False, 5, TOL
    )
except ValueError:
    bad_deg_refused = True
check(bad_deg_refused, "ABI target_degree >= current degree refuses with ValueError")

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
            # OBJECTS_MULTI requires confirmation before the numeric degree step.
            msg, done = cmd.feed("", ctx)
        if not done:
            msg, done = cmd.feed(str(target_degree), ctx)
        return msg, done

    # 2a. Degree 5 -> 3 on a genuine degree-5 rhino3dm.NurbsCurve + One Undo
    ctx = _UndoCtx(tolerance=0.001)
    orig5 = _make_nurbs(DEG5_PTS, DEG5_KNOTS, 5)
    orig5_copy = orig5.Duplicate()
    ctx.add("Curve5", orig5)
    msg, done = _run_changedegree(ctx, "Curve5", 3)
    res5 = ctx.geom_by_name("Curve5")
    check(done and res5 is not None and bool(res5.IsValid), "Cmd deg 5->3: completed with valid curve")
    check(int(res5.Degree) == 3, f"Cmd deg 5->3: result degree is 3 (got {res5.Degree})")
    check(
        int(res5.SpanCount) > 1
        and len(res5.Knots) > 6
        and all(int(res5.Knots.KnotMultiplicity(i)) == 1 for i in range(3, len(res5.Knots) - 3)),
        "Cmd deg 5->3: rhino3dm reports multi-span simple interior knots",
    )
    check(
        _dist_pt(orig5_copy.PointAtStart, res5.PointAtStart) < 1e-12
        and _dist_pt(orig5_copy.PointAtEnd, res5.PointAtEnd) < 1e-12,
        "Cmd deg 5->3: rhino3dm endpoints match within 1e-12",
    )
    dom = orig5_copy.Domain
    max_dev_r3 = max(
        _dist_pt(
            orig5_copy.PointAt(dom.T0 + (dom.T1 - dom.T0) * i / 100.0),
            res5.PointAt(dom.T0 + (dom.T1 - dom.T0) * i / 100.0),
        )
        for i in range(101)
    )
    check(max_dev_r3 < 0.001, f"Cmd deg 5->3: rhino3dm PointAt spot check {max_dev_r3:g} < 0.001")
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

    # 2b. Degree-2 curve raised to degree 3 via ChangeDegreeCmd, lowered back to degree 2: < 1e-10
    ctx2 = _UndoCtx(tolerance=0.001)
    quad = _make_nurbs([(0.0, 0.0, 0.0), (3.5, 7.2, -1.8), (9.0, 1.0, 4.0)], [0.0, 0.0, 1.0, 1.0], 2)
    quad_ref = quad.Duplicate()
    ctx2.add("Quad", quad)
    _run_changedegree(ctx2, "Quad", 3)
    raised = ctx2.geom_by_name("Quad")
    check(int(raised.Degree) == 3, "Cmd raised-quad: raised to degree 3 first")
    _run_changedegree(ctx2, "Quad", 2)
    lowered2 = ctx2.geom_by_name("Quad")
    check(int(lowered2.Degree) == 2 and bool(lowered2.IsValid), "Cmd raised-quad: lowered back to degree 2")
    dom2 = quad_ref.Domain
    max_dev_quad = max(
        _dist_pt(
            quad_ref.PointAt(dom2.T0 + (dom2.T1 - dom2.T0) * i / 20.0),
            lowered2.PointAt(dom2.T0 + (dom2.T1 - dom2.T0) * i / 20.0),
        )
        for i in range(21)
    )
    check(max_dev_quad < 1e-10, f"Cmd raised-quad 3->2: rhino3dm PointAt max dev {max_dev_quad:g} < 1e-10")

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
