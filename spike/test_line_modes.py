"""Line: the reference CAD application's prompts and the Angled / FourPoint / Bisector modes.

MEASURED (docs/measured/research_all_13/notes/082-Line.md, every point typed):

* prompts `Start of line` / `End of line`; with BothSides the first is `Middle of line`;
  BothSides from (0,0,0) to (4,0,0) is (-4,0,0)-(4,0,0);
* Angled: base (0,0,0)-(4,0,0), `Pivot angle` 45 in the FRONT CPlane, end pick projected
  onto the angled direction -> (0,0,0)-(1,0,1), length sqrt 2;
* FourPoint: base (0,0,0)-(4,0,0), start (1,0,0), end (7,0,0) -> (1,0,0)-(7,0,0);
* Bisector: (0,0,0), (2,0,0), (0,2,0), end (3,3,0) -> (0,0,0)-(3,3,0), length 3 sqrt 2;
* a zero-length line re-prompts `End of line` with NO message and builds nothing.

The Angled end is fed as world (2,0,0): the reference CAD application's typed end (2,2,0) lay off the Front CPlane
(the note's own FourPoint attempt shows inputs landing on it), and (2,0,0) projects onto
the 45-degree direction at exactly sqrt 2, the measured length.

Run: tools/blender-patched/5.2/python/bin/python3.13 spike/test_line_modes.py
"""
import importlib.util
import math
import os
import sys
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def _load(name, rel):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cplane = _load("narwhal3d.cplane", "narwhal3d/cplane.py")
bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
model = _load("narwhal3d.model", "narwhal3d/model.py")
_load("narwhal3d.options", "narwhal3d/options.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(("  ok   " if ok else "  FAIL ") + label)


class Ctx:
    def __init__(self, plane=None):
        self.model = model.NarwhalModel()
        self.added = []
        self.plane = plane
        self.undo_begins = 0
        self.undo_ends = 0
        self.undo_steps = 0
        self._undo_depth = 0
        self._step_changed = False
        self.undo = types.SimpleNamespace(abandon=lambda: None)

    def add_geometry(self, geom, base_name, layer_index=None):
        self.added.append(geom)
        if self._undo_depth > 0:
            self._step_changed = True
        name = f"{base_name}{len(self.added)}"
        self.model.add_object(geom, name, 0)
        return name, name

    def active_cplane(self):
        return self.plane

    def selected_objects(self):
        return []

    def note_change(self, label=None):
        if self._undo_depth > 0:
            self._step_changed = True

    def begin_undo(self, label=None):
        if self._undo_depth == 0:
            self.undo_begins += 1
            self._step_changed = False
        self._undo_depth += 1

    def end_undo(self):
        self._undo_depth = max(0, self._undo_depth - 1)
        if self._undo_depth == 0:
            self.undo_ends += 1
            if self._step_changed:
                self.undo_steps += 1
                self._step_changed = False


def run(lines, plane=None, seed_geoms=()):
    ctx = Ctx(plane)
    for idx, g in enumerate(seed_geoms, 1):
        ctx.model.add_object(g, f"Seed{idx}", 0)
    cmd = commands.LineCmd()
    msg, done = cmd.begin(ctx)
    msgs = [msg]
    prompts = [cmd.prompt]
    for line in lines:
        if done:
            break
        msg, done = cmd.feed(line, ctx)
        msgs.append(msg)
        prompts.append(cmd.prompt)
    return ctx, cmd, msgs, prompts, done


def ends(geom):
    return [tuple(round(c, 9) + 0.0 for c in (p.X, p.Y, p.Z))
            for p in (geom.PointAtStart, geom.PointAtEnd)]


def base(prompt):
    return prompt.split(" (")[0].rstrip(":")


ctx, cmd, msgs, prompts, done = run(["0,0,0", "4,0,0"])
check([base(p) for p in prompts[:2]] == ["Start of line", "End of line"],
      f"plain Line prompts Start/End of line ({prompts[:2]})")
check(done and ends(ctx.added[0]) == [(0, 0, 0), (4, 0, 0)], "plain line (0,0,0)-(4,0,0)")

ctx, cmd, msgs, prompts, done = run(["BothSides=Yes", "0,0,0", "4,0,0"])
check(base(prompts[1]) == "Middle of line", f"BothSides: 'Middle of line' ({prompts[1]!r})")
check(done and ends(ctx.added[0]) == [(-4, 0, 0), (4, 0, 0)], "BothSides (-4,0,0)-(4,0,0)")

ctx, cmd, msgs, prompts, done = run(["Angled", "w0,0,0", "w4,0,0", "45", "w2,0,0"],
                                   plane=cplane.WORLD_FRONT)
check([base(p) for p in prompts[1:5]] ==
      ["Start of base line", "End of base line", "Pivot angle", "End of line"],
      f"Angled prompts ({[base(p) for p in prompts[1:5]]})")
g = ctx.added[0] if ctx.added else None
check(done and g is not None and ends(g) == [(0, 0, 0), (1, 0, 1)]
      and abs(g.PointAtStart.DistanceTo(g.PointAtEnd) - math.sqrt(2)) < 1e-12,
      f"Angled 45 in Front: (0,0,0)-(1,0,1), sqrt 2 ({g and ends(g)})")
ctx, *_ = run(["Angled", "0,0,0", "4,0,0", "90", "3"])
check(ctx.added and ends(ctx.added[0]) == [(0, 0, 0), (0, 3, 0)],
      "Angled 90 in Top with a typed length 3: along +Y")

ctx, cmd, msgs, prompts, done = run(["FourPoint", "0,0,0", "4,0,0", "1,0,0", "7,0,0"])
check([base(p) for p in prompts[1:5]] ==
      ["Start of base line", "End of base line", "Start of line", "End of line"],
      f"FourPoint prompts ({[base(p) for p in prompts[1:5]]})")
check(done and ends(ctx.added[0]) == [(1, 0, 0), (7, 0, 0)], "FourPoint (1,0,0)-(7,0,0)")
ctx, *_ = run(["FourPoint", "0,0,0", "4,0,0", "1,2,0", "7,5,0"])
check(ctx.added and ends(ctx.added[0]) == [(1, 2, 0), (7, 2, 0)],
      "FourPoint: point 4 is projected onto the base direction from point 3")

ctx, cmd, msgs, prompts, done = run(["Bisector", "0,0,0", "2,0,0", "0,2,0", "3,3,0"])
check([base(p) for p in prompts[1:5]] ==
      ["Start of bisector line", "Start of angle to bisect", "End of angle to bisect",
       "End of line"], f"Bisector prompts ({[base(p) for p in prompts[1:5]]})")
g = ctx.added[0] if ctx.added else None
check(done and g is not None and ends(g) == [(0, 0, 0), (3, 3, 0)]
      and abs(g.PointAtStart.DistanceTo(g.PointAtEnd) - 3 * math.sqrt(2)) < 1e-12,
      f"Bisector (0,0,0)-(3,3,0), 3 sqrt 2 ({g and ends(g)})")

ctx, cmd, msgs, prompts, done = run(["5,5,0", "5,5,0"])
check(not done and msgs[-1] is None and not ctx.added and base(cmd.prompt) == "End of line",
      f"zero length re-prompts End of line silently ({msgs[-1]!r}, {cmd.prompt!r})")
msg, done = cmd.feed("6,5,0", ctx)
check(done and ends(ctx.added[0]) == [(5, 5, 0), (6, 5, 0)], "...and the next end builds")

# --- Issue #34: Normal, Extension, PointOnCurve, 2Curves ---
# Normal on a planar surface (XY plane at z=0 -> normal +Z)
plane_srf = r3.PlaneSurface(r3.Plane.WorldXY(), r3.Interval(0, 10), r3.Interval(0, 10))
ctx, cmd, msgs, prompts, done = run(["Normal", "3,4,0.2", "5"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[plane_srf])
check(done and len(ctx.added) == 1 and ends(ctx.added[0]) == [(3, 4, 0), (3, 4, 5)]
      and ctx.undo_begins == ctx.undo_ends,
      f"Normal on XY surface: (3,4,0)-(3,4,5) ({msgs[-1]!r})")

# Normal on a curve (X-axis line -> in-CPlane normal +Y) with BothSides
base_line = bridge.make_line((0, 0, 0), (10, 0, 0))
ctx, cmd, msgs, prompts, done = run(["BothSides=Yes", "Normal", "2,0.1,0", "3"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[base_line])
check(done and len(ctx.added) == 1 and ends(ctx.added[0]) == [(2, -3, 0), (2, 3, 0)],
      f"Normal on curve with BothSides: (2,-3,0)-(2,3,0) ({msgs[-1]!r})")

# Extension near end and near start, plus closed curve refusal
ctx, cmd, msgs, prompts, done = run(["Extension", "9.5,0.1,0", "4"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[base_line])
check(done and len(ctx.added) == 1 and ends(ctx.added[0]) == [(10, 0, 0), (14, 0, 0)],
      f"Extension near end: (10,0,0)-(14,0,0) ({msgs[-1]!r})")
ctx, cmd, msgs, prompts, done = run(["Extension", "0.5,0,0", "3"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[base_line])
check(done and len(ctx.added) == 1 and ends(ctx.added[0]) == [(0, 0, 0), (-3, 0, 0)],
      f"Extension near start: (0,0,0)-(-3,0,0) ({msgs[-1]!r})")
c_closed = bridge.make_circle((0, 0, 0), 2.0, cplane.WORLD_TOP)
ctx, cmd, msgs, prompts, done = run(["Extension", "2,0,0", "3"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[c_closed])
check(done and not ctx.added and "closed" in (msgs[-1] or ""),
      f"Extension refuses closed curve explicitly ({msgs[-1]!r})")

# Perpendicular / Tangent -> PointOnCurve
ctx, cmd, msgs, prompts, done = run(["Perpendicular", "PointOnCurve", "4,0.2,0", "6,3,0"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[base_line])
check(done and len(ctx.added) == 1 and ends(ctx.added[0]) == [(4, 0, 0), (4, 3, 0)],
      f"Perpendicular PointOnCurve: (4,0,0)-(4,3,0) ({msgs[-1]!r})")
ctx, cmd, msgs, prompts, done = run(["Tangent", "PointOnCurve", "4,0.2,0", "5"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[base_line])
check(done and len(ctx.added) == 1 and ends(ctx.added[0]) == [(4, 0, 0), (9, 0, 0)],
      f"Tangent PointOnCurve typed length: (4,0,0)-(9,0,0) ({msgs[-1]!r})")

# Perpendicular / Tangent -> 2Curves
c1 = bridge.make_circle((0, 0, 0), 2.0, cplane.WORLD_TOP)
c2 = bridge.make_circle((10, 0, 0), 2.0, cplane.WORLD_TOP)
ctx, cmd, msgs, prompts, done = run(["Tangent", "2Curves", "0.2,2,0", "9.8,2,0"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[c1, c2])
check(done and len(ctx.added) == 1 and ends(ctx.added[0]) == [(0, 2, 0), (10, 2, 0)],
      f"Tangent 2Curves equal circles: (0,2,0)-(10,2,0) ({msgs[-1]!r})")
ctx, cmd, msgs, prompts, done = run(["Perpendicular", "2Curves", "2,0.2,0", "8,0.2,0"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[c1, c2])
check(done and len(ctx.added) == 1 and ends(ctx.added[0]) == [(2, 0, 0), (8, 0, 0)],
      f"Perpendicular 2Curves circles: (2,0,0)-(8,0,0) ({msgs[-1]!r})")
c_outer = bridge.make_circle((0, 0, 0), 5.0, cplane.WORLD_TOP)
ctx, cmd, msgs, prompts, done = run(["Tangent", "2Curves", "0,2,0", "0,5,0"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[c1, c_outer])
check(done and not ctx.added and "no tangent line" in (msgs[-1] or ""),
      f"Tangent 2Curves concentric circles refused ({msgs[-1]!r})")

# Exact rational NURBS ellipses: upper external tangent between congruent ellipses (a=4, b=2)
# centered at (0,0,0) and (10,4,0) has exact slope m = 2/5 and exact tangency points
# P1 = (-16/sqrt(41), 10/sqrt(41), 0), P2 = (10 - 16/sqrt(41), 4 + 10/sqrt(41), 0).
e1 = bridge.make_ellipse((0, 0, 0), (4, 0, 0), (0, 2, 0))
e2 = bridge.make_ellipse((10, 4, 0), (14, 4, 0), (10, 6, 0))
ctx, cmd, msgs, prompts, done = run(["Tangent", "2Curves", "-2,1.8,0", "8,5.8,0"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[e1, e2])
s41 = math.sqrt(41.0)
exp_e1 = (-16.0 / s41, 10.0 / s41, 0.0)
exp_e2 = (10.0 - 16.0 / s41, 4.0 + 10.0 / s41, 0.0)
if done and len(ctx.added) == 1:
    gp = ctx.added[0]
    ep1 = (gp.PointAtStart.X, gp.PointAtStart.Y, gp.PointAtStart.Z)
    ep2 = (gp.PointAtEnd.X, gp.PointAtEnd.Y, gp.PointAtEnd.Z)
    d_dir = (ep2[0] - ep1[0], ep2[1] - ep1[1], ep2[2] - ep1[2])
    dn = math.sqrt(sum(c * c for c in d_dir))
    u_dir = tuple(c / dn for c in d_dir)
    ex_dir = (10.0 / math.hypot(10.0, 4.0), 4.0 / math.hypot(10.0, 4.0), 0.0)
    deg_err = math.degrees(math.asin(min(1.0, abs(u_dir[0] * ex_dir[1] - u_dir[1] * ex_dir[0]))))
    ok_ell = (math.dist(ep1, exp_e1) < 1e-11 and math.dist(ep2, exp_e2) < 1e-11 and deg_err < 1e-9)
else:
    ep1 = ep2 = None
    deg_err = float("inf")
    ok_ell = False
check(ok_ell, f"Tangent 2Curves exact NURBS ellipses (<1e-11 pos, <1e-9 deg; deg={deg_err:.2e})")

# A failing nurbs_data.arrays is reported as a ValueError naming the curve, never re-read by hand.
import narwhal3d.native_line_modes as nlm_mod
import narwhal3d.nurbs_data as nurbs_data_mod

_real_arrays = nurbs_data_mod.arrays
try:
    def _boom(_nc):
        raise RuntimeError("boom")
    nurbs_data_mod.arrays = _boom
    try:
        nlm_mod.pack_curve(e1)
        packed_err = None
    except ValueError as exc:
        packed_err = str(exc)
finally:
    nurbs_data_mod.arrays = _real_arrays
check(packed_err is not None and "NurbsCurve" in packed_err and "boom" in packed_err,
      f"pack_curve reports a failing nurbs_data.arrays as a ValueError ({packed_err!r})")
check(nlm_mod.pack_curve(e1)[0] == nlm_mod.CURVE_NURBS_CLOSED, "pack_curve packs the ellipse once arrays works")

# Hidden curves and out-of-tolerance picks refused in Extension, PointOnCurve, 2Curves, Normal
ctx_hid = Ctx(cplane.WORLD_TOP)
ctx_hid.model.add_object(bridge.make_line((0, 0, 0), (10, 0, 0)), "HiddenLine", 0)
ctx_hid.model.file.Objects[0].Attributes.Mode = r3.ObjectMode.Hidden
for label, inputs in (
    ("Extension", ["Extension", "9.5,0.1,0", "4"]),
    ("PointOnCurve", ["Perpendicular", "PointOnCurve", "4,0.1,0", "4,3,0"]),
    ("2Curves", ["Tangent", "2Curves", "2,0,0", "8,0,0"]),
    ("Normal", ["Normal", "3,0.1,0", "5"]),
):
    c_h = commands.LineCmd()
    m_h, d_h = c_h.begin(ctx_hid)
    for ln in inputs:
        if d_h:
            break
        m_h, d_h = c_h.feed(ln, ctx_hid)
    check(d_h and not ctx_hid.added and "pick tolerance" in (m_h or ""),
          f"{label} skips ObjectMode.Hidden curve ({m_h!r})")

for label, inputs, geoms in (
    ("Extension", ["Extension", "100,100,0", "4"], [base_line]),
    ("PointOnCurve", ["Perpendicular", "PointOnCurve", "100,100,0", "100,103,0"], [base_line]),
    ("2Curves", ["Tangent", "2Curves", "100,100,0", "110,100,0"], [c1, c2]),
    ("Normal", ["Normal", "100,100,0", "5"], [base_line]),
):
    ctx_far, _, msgs_far, _, done_far = run(inputs, plane=cplane.WORLD_TOP, seed_geoms=geoms)
    check(done_far and not ctx_far.added and "pick tolerance" in (msgs_far[-1] or ""),
          f"{label} refuses out-of-tolerance pick ({msgs_far[-1]!r})")

# --- Issue #400: Line Perpendicular/Tangent -> Point via Rust exact curve solver ---
# 1. Tangent from (8,0,0) to ellipse x^2/16 + y^2/4 = 1, pick near (2,1.7,0) -> (2, sqrt(3), 0)
ell_p2c = bridge.make_ellipse((0, 0, 0), (4, 0, 0), (0, 2, 0))
ctx, cmd, msgs, prompts, done = run(["Tangent", "8,0,0", "2,1.7,0"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[ell_p2c])
g = ctx.added[0] if ctx.added else None
check(done and len(ctx.added) == 1 and ctx.undo_steps == 1 and g is not None
      and g.PointAtStart.DistanceTo(r3.Point3d(8.0, 0.0, 0.0)) < 1e-12
      and g.PointAtEnd.DistanceTo(r3.Point3d(2.0, math.sqrt(3.0), 0.0)) < 1e-12,
      f"Tangent Point to ellipse: (8,0,0)-(2,sqrt(3),0), 1 Undo step ({msgs[-1]!r})")

# 2. Perpendicular from (0,2,0) to parabola y = x^2 (degree-2 NURBS), pick near (1.2,1.5,0)
parabola = r3.NurbsCurve.CreateControlPointCurve(
    [r3.Point3d(-2.0, 4.0, 0.0), r3.Point3d(0.0, -4.0, 0.0), r3.Point3d(2.0, 4.0, 0.0)],
    2,
)
ctx, cmd, msgs, prompts, done = run(["Perpendicular", "0,2,0", "1.2,1.5,0"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[parabola])
g = ctx.added[0] if ctx.added else None
check(done and len(ctx.added) == 1 and ctx.undo_steps == 1 and g is not None
      and g.PointAtStart.DistanceTo(r3.Point3d(0.0, 2.0, 0.0)) < 1e-12
      and g.PointAtEnd.DistanceTo(r3.Point3d(math.sqrt(1.5), 1.5, 0.0)) < 1e-12,
      f"Perpendicular Point to parabola: (0,2,0)-(sqrt(1.5),1.5,0), 1 Undo step ({msgs[-1]!r})")

# 3. Perpendicular, rational: from (0,3,0) to circle centered at (10,0,0) r=5 (both Circle and
#    rational NURBS forms), pick near (5,1,0) -> (10 - 50/sqrt(109), 15/sqrt(109), 0)
s109 = math.sqrt(109.0)
exp_circ_pt = r3.Point3d(10.0 - 50.0 / s109, 15.0 / s109, 0.0)
for label, circ_geom in (
    ("circle", bridge.make_circle((10, 0, 0), 5.0, cplane.WORLD_TOP)),
    ("rational NURBS circle", bridge.make_ellipse((10, 0, 0), (15, 0, 0), (10, 5, 0))),
):
    ctx, cmd, msgs, prompts, done = run(["Perpendicular", "0,3,0", "5,1,0"],
                                        plane=cplane.WORLD_TOP, seed_geoms=[circ_geom])
    g = ctx.added[0] if ctx.added else None
    check(done and len(ctx.added) == 1 and ctx.undo_steps == 1 and g is not None
          and g.PointAtStart.DistanceTo(r3.Point3d(0.0, 3.0, 0.0)) < 1e-12
          and g.PointAtEnd.DistanceTo(exp_circ_pt) < 1e-12,
          f"Perpendicular Point to {label}: 1e-12 + 1 Undo step ({msgs[-1]!r})")

# 4. Refusal: Tangent from (10,0,0), center of that circle, has no solution.
circ_r5 = bridge.make_circle((10, 0, 0), 5.0, cplane.WORLD_TOP)
ctx, cmd, msgs, prompts, done = run(["Tangent", "10,0,0", "5,1,0"],
                                    plane=cplane.WORLD_TOP, seed_geoms=[circ_r5])
check(done and not ctx.added and ctx.undo_steps == 0
      and msgs[-1] == "Line: no tangent point on that curve near the pick",
      f"Tangent Point from circle center refused ({msgs[-1]!r})")

failed = [label for ok, label in checks if not ok]
print(f"\n{len(checks) - len(failed)}/{len(checks)} passed")
sys.exit(1 if failed else 0)
