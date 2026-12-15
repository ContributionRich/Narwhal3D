"""Tests for Rectangle AroundCurve and Plane AroundCurve (#451).

Verifies:
- Mode activation, prompts, mode-order guards, and mode switching.
- Exact perpendicular plane frame via Rust pure_core (reusing picture.around_curve_frame):
  - Line (0,0,0)->(0,0,10) picked at z=4 (and off-curve snap): center (0,0,4),
    plane normal +-Z, every corner at z=4 within 1e-9.
  - Arc (via r3.Arc(...).ToNurbsCurve()): plane normal equals arc tangent at picked
    parameter within 1e-9.
  - 3D cubic NURBS curve: plane normal equals curve tangent at picked parameter within 1e-9.
- Rectangle output is a closed planar polyline curve; Plane output is one planar face.
- Single Undo/Redo step on commit, zero Undo steps on refusal.
- Explicit refusals (missing curve, non-curve, ambiguous circle center, zero-area corner,
  AroundCurve after first pick) and unimplemented options staying honest.
"""
import importlib.util
import math
import os
import sys
import types
from unittest.mock import patch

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
analysis = _load("narwhal3d.analysis", "narwhal3d/analysis.py")
nearest = _load("narwhal3d.nearest", "narwhal3d/nearest.py")
undo = _load("narwhal3d.undo", "narwhal3d/undo.py")
_load("narwhal3d.options", "narwhal3d/options.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

_OCCT = bridge._occt()
_HAVE_OCCT = bool(_OCCT is not None and _OCCT.available())


class _HeadlessModel:
    """Minimal document store with snapshot/restore for UndoStack verification."""

    def __init__(self):
        self._items = []
        self._revision = 0

    def add_object(self, geom, name):
        self._items.append((name, geom))
        self._revision += 1
        return name, name

    def snapshot(self):
        return list(self._items)

    def restore(self, snap):
        self._items = list(snap)
        self._revision += 1

    # The native Rectangle session (#415) binds its effect to the registry revision and
    # holds a rollback scope across the publication; this store has nothing to roll back.
    def object_registry_revision(self):
        return {"revision": self._revision}

    def rollback_scope(self):
        return types.SimpleNamespace(release=lambda: None)

    def geom_by_name(self, name):
        for nm, g in self._items:
            if nm == name:
                return g
        return None

    def objects(self):
        return list(self._items)


class Ctx:
    """Headless command context with real UndoStack and active CPlane."""

    def __init__(self, plane=None):
        self.model = _HeadlessModel()
        self.plane = plane or cplane.WORLD_TOP
        self.undo = undo.UndoStack()
        self.counters = {}
        self.n = 0
        self._selected = []

    def begin_undo(self, name):
        return self.undo.begin(name)

    def end_undo(self):
        return self.undo.end()

    def note_change(self, name=None):
        if not self.undo.enabled:
            return False
        if self.undo.recording and self.undo.captured:
            return False
        implicit = not self.undo.recording
        if implicit:
            self.undo.begin(name or "Change")
        captured = self.undo.capture(self.model.snapshot())
        if implicit:
            self.undo.end()
        return captured

    def undo_last(self):
        if not self.undo.can_undo:
            return None
        name = self.undo.undo_name
        record = self.undo.undo(self.model.snapshot())
        self.model.restore(record.before)
        return name

    def redo_last(self):
        if not self.undo.can_redo:
            return None
        name = self.undo.redo_name
        record = self.undo.redo(self.model.snapshot())
        self.model.restore(record.after)
        return name

    def active_cplane(self):
        return self.plane

    def selected_objects(self):
        return list(self._selected)

    def add_geometry(self, geom, base_name, layer_index=None):
        self.note_change(base_name)
        self.n += 1
        nm = f"{base_name}_{self.n}"
        self.model.add_object(geom, nm)
        return nm, nm

    def geom_by_name(self, name):
        return self.model.geom_by_name(name)


def _planar_srf_fallback(curves):
    """Fallback planar Brep builder used ONLY when OCCT is absent (Windows headless)."""
    out = []
    for crv in curves:
        verts = bridge._polyline_vertices(crv)
        p0, p1, p3 = verts[0], verts[1], verts[3]
        u = cplane.normalize(tuple(p1[i] - p0[i] for i in range(3)))
        v = cplane.normalize(tuple(p3[i] - p0[i] for i in range(3)))
        pl = r3.Plane(r3.Point3d(*p0), r3.Vector3d(*u), r3.Vector3d(*v))
        brep = r3.Brep.CreateTrimmedPlane(pl, crv)
        if brep is None:
            raise ValueError("CreateTrimmedPlane returned None")
        out.append(brep)
    return out


checks = 0
failures = []


def check(cond, msg):
    global checks
    checks += 1
    if not cond:
        failures.append(msg)
        print(f"  FAIL {msg}")
    else:
        print(f"  ok   {msg}")


def dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def cross(a, b):
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def norm(a):
    return math.sqrt(dot(a, a))


def unit(a):
    n = norm(a)
    return (a[0] / n, a[1] / n, a[2] / n)


def sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def rect_corners_and_normal(curve):
    verts = bridge._polyline_vertices(curve)
    corners = verts[:4]
    center = tuple(sum(c[i] for c in corners) / 4.0 for i in range(3))
    e1 = sub(corners[1], corners[0])
    e2 = sub(corners[3], corners[0])
    normal = unit(cross(e1, e2))
    return verts, corners, center, normal


def run_cmd(cmd_cls, ctx, lines):
    cmd = cmd_cls()
    msg, done = cmd.begin(ctx)
    for line in lines:
        if done:
            break
        msg, done = cmd.feed(line, ctx)
    return cmd, msg, done


def run_plane(ctx, lines):
    if _HAVE_OCCT:
        return run_cmd(commands.PlaneCmd, ctx, lines)
    with patch.object(bridge, "make_planar_srf", side_effect=_planar_srf_fallback):
        return run_cmd(commands.PlaneCmd, ctx, lines)


def face_normal_and_corners(brep):
    face = brep.Faces[0]
    u_mid = 0.5 * (face.Domain(0).T0 + face.Domain(0).T1)
    v_mid = 0.5 * (face.Domain(1).T0 + face.Domain(1).T1)
    n = face.NormalAt(u_mid, v_mid)
    normal = unit((n.X, n.Y, n.Z))
    pts = []
    for v in brep.Vertices:
        p = v.Location
        pts.append((p.X, p.Y, p.Z))
    return normal, pts


# ---------------------------------------------------------------------------
# 1. Mode activation, prompts, and guards
# ---------------------------------------------------------------------------
print("-- 1. Mode activation, prompts, and guards --")
for cmd_cls, expected_center_prompt in (
    (commands.RectangleCmd, "Center of rectangle:"),
    (commands.PlaneCmd, "Center of plane:"),
):
    ctx_m = Ctx()
    cmd = cmd_cls()
    cmd.begin(ctx_m)
    msg, done = cmd.feed("AroundCurve", ctx_m)
    check(not done and "not implemented yet" not in (msg or ""),
          f"{cmd.name} AroundCurve accepted ({msg!r})")
    check(cmd.steps == [
        ("Select curve:", commands.OBJECTS),
        (expected_center_prompt, commands.POINT),
        ("Corner:", commands.POINT),
    ], f"{cmd.name} AroundCurve steps match expected prompts ({cmd.steps})")

    # Guard: AroundCurve after first point is refused
    ctx_g = Ctx()
    cmd_g = cmd_cls()
    cmd_g.begin(ctx_g)
    cmd_g.feed("0,0,0", ctx_g)
    msg_g, done_g = cmd_g.feed("AroundCurve", ctx_g)
    check(not done_g and "before the first point" in (msg_g or ""),
          f"{cmd_g.name} AroundCurve after first pick refused ({msg_g!r})")

    # EdgeMidpoint (fixfwd #556) is a separate implemented mode: choosing it after
    # AroundCurve leaves AroundCurve and asks for the first edge midpoint.
    ctx_u = Ctx()
    cmd_u = cmd_cls()
    cmd_u.begin(ctx_u)
    cmd_u.feed("AroundCurve", ctx_u)
    msg_u, done_u = cmd_u.feed("EdgeMidpoint", ctx_u)
    check(not done_u and "not implemented" not in (msg_u or "")
          and not getattr(cmd_u, "_around_curve_rect", False)
          and cmd_u.steps[0][0] == "Midpoint of first edge:",
          f"{cmd_u.name} EdgeMidpoint replaces AroundCurve ({msg_u!r}, {cmd_u.steps[:1]!r})")


# ---------------------------------------------------------------------------
# 2. Line (0,0,0) -> (0,0,10) with center at z=4 (on-curve and off-curve snap)
# ---------------------------------------------------------------------------
print("\n-- 2. Vertical line (0,0,0)->(0,0,10) at z=4 --")
ctx_line = Ctx()
ctx_line.add_geometry(bridge.make_line((0, 0, 0), (0, 0, 10)), "ZLine")
ctx_line.undo.clear()

_c, msg_r, done_r = run_cmd(
    commands.RectangleCmd, ctx_line, ["AroundCurve", "ZLine_1", "0,0,4", "3,2,4"]
)
objs = ctx_line.model.objects()
check(done_r and len(objs) == 2, f"Rectangle AroundCurve on ZLine succeeds ({msg_r!r})")
rect_geom = objs[-1][1]
check(isinstance(rect_geom, r3.PolylineCurve) and rect_geom.IsClosed,
      "Rectangle output is a closed polyline curve")
verts, corners, center, normal = rect_corners_and_normal(rect_geom)
check(len(verts) == 5 and len(corners) == 4, f"Rectangle has 4 corners + closing vertex ({len(verts)})")
check(math.dist(center, (0.0, 0.0, 4.0)) < 1e-9, f"Rectangle center is (0,0,4) ({center})")
check(abs(abs(dot(normal, (0.0, 0.0, 1.0))) - 1.0) < 1e-9,
      f"Rectangle plane normal is +-Z ({normal})")
check(all(abs(c[2] - 4.0) < 1e-9 for c in corners),
      f"Every corner has z=4 within 1e-9 ({corners})")

# Single Undo & Redo for Rectangle
check(ctx_line.undo.can_undo and ctx_line.undo.undo_name == "Rectangle",
      f"Exactly one Rectangle undo step recorded ({ctx_line.undo.undo_name!r})")
ctx_line.undo_last()
check(len(ctx_line.model.objects()) == 1 and ctx_line.geom_by_name("ZLine_1") is not None,
      "Single Undo removes Rectangle and preserves ZLine_1")
ctx_line.redo_last()
check(len(ctx_line.model.objects()) == 2, "Redo restores Rectangle")

# Off-curve pick (2.5, -1.5, 4) snaps to (0, 0, 4) on ZLine
ctx_snap = Ctx()
ctx_snap.add_geometry(bridge.make_line((0, 0, 0), (0, 0, 10)), "ZLine")
ctx_snap.undo.clear()
_c_s, msg_s, done_s = run_cmd(
    commands.RectangleCmd, ctx_snap, ["AroundCurve", "ZLine_1", "2.5,-1.5,4", "3,2,9"]
)
snap_geom = ctx_snap.model.objects()[-1][1]
_, snap_corners, snap_center, snap_normal = rect_corners_and_normal(snap_geom)
check(done_s and math.dist(snap_center, (0.0, 0.0, 4.0)) < 1e-9,
      f"Off-curve pick snaps center to (0,0,4) ({snap_center})")
check(all(abs(c[2] - 4.0) < 1e-9 for c in snap_corners),
      "Off-plane corner pick is projected into perpendicular plane z=4")

# Plane AroundCurve on ZLine
ctx_pl = Ctx()
ctx_pl.add_geometry(bridge.make_line((0, 0, 0), (0, 0, 10)), "ZLine")
ctx_pl.undo.clear()
_cp, msg_p, done_p = run_plane(
    ctx_pl, ["AroundCurve", "ZLine_1", "0,0,4", "3,2,4"]
)
pl_objs = ctx_pl.model.objects()
check(done_p and len(pl_objs) == 2,
      f"Plane AroundCurve on ZLine succeeds ({msg_p!r}; occt={_HAVE_OCCT})")
pl_geom = pl_objs[-1][1]
check(isinstance(pl_geom, r3.Brep) and len(pl_geom.Faces) == 1 and pl_geom.Faces[0].IsPlanar(),
      "Plane output is one planar Brep face")
pl_norm, pl_pts = face_normal_and_corners(pl_geom)
check(pl_norm is not None and abs(abs(dot(pl_norm, (0.0, 0.0, 1.0))) - 1.0) < 1e-9,
      f"Plane normal is +-Z ({pl_norm})")
check(len(pl_pts) == 4 and all(abs(p[2] - 4.0) < 1e-9 for p in pl_pts),
      f"Plane vertices all have z=4 within 1e-9 ({pl_pts})")
# The Area command's route: the exact recipe/master measure. (`analysis.surface_area` is
# untrimmed-NURBS quadrature only and refuses a trimmed planar face by name, #567.)
pl_mass = analysis.exact_mass(pl_geom, solid=False)
check(pl_mass is not None and abs(pl_mass["area"] - 24.0) < 1e-9,
      f"Plane area equals 6*4=24 exactly ({pl_mass})")
# Single Undo & Redo for Plane
check(ctx_pl.undo.can_undo and ctx_pl.undo.undo_name == "Plane",
      f"Exactly one Plane undo step recorded ({ctx_pl.undo.undo_name!r})")
ctx_pl.undo_last()
check(len(ctx_pl.model.objects()) == 1 and ctx_pl.geom_by_name("ZLine_1") is not None,
      "Single Undo removes Plane and preserves ZLine_1")
ctx_pl.redo_last()
check(len(ctx_pl.model.objects()) == 2, "Redo restores Plane")


# ---------------------------------------------------------------------------
# 3. Arc curve (plane normal == arc tangent at picked parameter within 1e-9)
#    Mutation target: using CPlane normal instead of tangent fails this test!
# ---------------------------------------------------------------------------
print("\n-- 3. Arc curve (normal == arc tangent at picked parameter) --")
arc = r3.Arc(r3.Point3d(10, 0, 0), r3.Point3d(10 * math.cos(math.pi / 4), 10 * math.sin(math.pi / 4), 0), r3.Point3d(0, 10, 0))
arc_crv = arc.ToNurbsCurve()
arc_pick = (10.0, 10.0, 0.0)  # off-curve pick -> snaps to 45 deg on arc
arc_cp = nearest.closest_point_on_curve(arc_crv, arc_pick)
arc_tan_v = arc_crv.TangentAt(arc_cp.t)
arc_tan = unit((arc_tan_v.X, arc_tan_v.Y, arc_tan_v.Z))
arc_pt = tuple(arc_cp.point)
# Pick a corner with non-zero offsets along both radial (x_axis) and Z (y_axis)
arc_corner = (arc_pt[0] + 2.0, arc_pt[1] + 2.0, arc_pt[2] + 3.0)
arc_corner_str = f"{arc_corner[0]},{arc_corner[1]},{arc_corner[2]}"

ctx_arc = Ctx()
ctx_arc.add_geometry(arc_crv, "ArcRail")
ctx_arc.undo.clear()
_ca, msg_ar, done_ar = run_cmd(
    commands.RectangleCmd, ctx_arc, ["AroundCurve", "ArcRail_1", "10,10,0", arc_corner_str]
)
check(done_ar and len(ctx_arc.model.objects()) == 2,
      f"Rectangle AroundCurve on Arc succeeds ({msg_ar!r})")
arc_rect = ctx_arc.model.objects()[-1][1]
_, ar_corners, ar_center, ar_normal = rect_corners_and_normal(arc_rect)
check(math.dist(ar_center, arc_pt) < 1e-9,
      f"Arc Rectangle center matches snapped arc point ({ar_center} vs {arc_pt})")
check(abs(abs(dot(ar_normal, arc_tan)) - 1.0) < 1e-9,
      f"Arc Rectangle normal equals arc tangent within 1e-9 (dot={dot(ar_normal, arc_tan)})")
check(all(abs(dot(sub(c, arc_pt), arc_tan)) < 1e-9 for c in ar_corners),
      "All 4 corners of Arc Rectangle lie perpendicular to arc tangent")

# Plane AroundCurve on Arc
ctx_ap = Ctx()
ctx_ap.add_geometry(arc_crv, "ArcRail")
ctx_ap.undo.clear()
_cap, msg_ap, done_ap = run_plane(
    ctx_ap, ["AroundCurve", "ArcRail_1", "10,10,0", arc_corner_str]
)
check(done_ap and len(ctx_ap.model.objects()) == 2,
      f"Plane AroundCurve on Arc succeeds ({msg_ap!r})")
ap_geom = ctx_ap.model.objects()[-1][1]
check(isinstance(ap_geom, r3.Brep) and len(ap_geom.Faces) == 1 and ap_geom.Faces[0].IsPlanar(),
      "Arc Plane output is one planar Brep face")
ap_norm, ap_pts = face_normal_and_corners(ap_geom)
check(ap_norm is not None and abs(abs(dot(ap_norm, arc_tan)) - 1.0) < 1e-9,
      f"Arc Plane normal equals arc tangent within 1e-9 (dot={dot(ap_norm, arc_tan)})")
check(all(abs(dot(sub(p, arc_pt), arc_tan)) < 1e-9 for p in ap_pts),
      "All vertices of Arc Plane lie perpendicular to arc tangent")


# ---------------------------------------------------------------------------
# 4. 3D Cubic NURBS curve
# ---------------------------------------------------------------------------
print("\n-- 4. 3D cubic NURBS curve --")
pts_3d = r3.Point3dList(4)
for p in ((0, 0, 0), (4, 3, 2), (8, -2, 6), (12, 4, 9)):
    pts_3d.Add(*p)
nurbs_crv = r3.NurbsCurve.Create(False, 3, pts_3d)
t_mid = 0.5 * (nurbs_crv.Domain.T0 + nurbs_crv.Domain.T1)
p_mid_3d = nurbs_crv.PointAt(t_mid)
nurbs_pick = (p_mid_3d.X, p_mid_3d.Y, p_mid_3d.Z)
nurbs_cp = nearest.closest_point_on_curve(nurbs_crv, nurbs_pick)
nurbs_tan_v = nurbs_crv.TangentAt(nurbs_cp.t)
nurbs_tan = unit((nurbs_tan_v.X, nurbs_tan_v.Y, nurbs_tan_v.Z))
nurbs_pt = tuple(nurbs_cp.point)
# Build an unambiguous corner off both basis axes
nurbs_corner = (nurbs_pt[0] + 1.5, nurbs_pt[1] - 2.0, nurbs_pt[2] + 3.0)
nurbs_pick_str = f"{nurbs_pick[0]},{nurbs_pick[1]},{nurbs_pick[2]}"
nurbs_corner_str = f"{nurbs_corner[0]},{nurbs_corner[1]},{nurbs_corner[2]}"

ctx_n = Ctx()
ctx_n.add_geometry(nurbs_crv, "Spline")
ctx_n.undo.clear()
_cn, msg_nr, done_nr = run_cmd(
    commands.RectangleCmd, ctx_n, ["AroundCurve", "Spline_1", nurbs_pick_str, nurbs_corner_str]
)
check(done_nr and len(ctx_n.model.objects()) == 2,
      f"Rectangle AroundCurve on 3D NURBS succeeds ({msg_nr!r})")
nr_geom = ctx_n.model.objects()[-1][1]
_, nr_corners, nr_center, nr_normal = rect_corners_and_normal(nr_geom)
check(math.dist(nr_center, nurbs_pt) < 1e-9,
      f"NURBS Rectangle center matches curve point ({nr_center})")
check(abs(abs(dot(nr_normal, nurbs_tan)) - 1.0) < 1e-9,
      f"NURBS Rectangle normal equals curve tangent within 1e-9 (dot={dot(nr_normal, nurbs_tan)})")

ctx_np = Ctx()
ctx_np.add_geometry(nurbs_crv, "Spline")
ctx_np.undo.clear()
_cnp, msg_np, done_np = run_plane(
    ctx_np, ["AroundCurve", "Spline_1", nurbs_pick_str, nurbs_corner_str]
)
check(done_np and len(ctx_np.model.objects()) == 2,
      f"Plane AroundCurve on 3D NURBS succeeds ({msg_np!r})")
np_geom = ctx_np.model.objects()[-1][1]
np_norm, _ = face_normal_and_corners(np_geom)
check(isinstance(np_geom, r3.Brep) and len(np_geom.Faces) == 1 and np_geom.Faces[0].IsPlanar(),
      "NURBS Plane output is one planar Brep face")
check(np_norm is not None and abs(abs(dot(np_norm, nurbs_tan)) - 1.0) < 1e-9,
      f"NURBS Plane normal equals curve tangent within 1e-9 (dot={dot(np_norm, nurbs_tan)})")


# ---------------------------------------------------------------------------
# 5. Rounded + AroundCurve combination on Rectangle
# ---------------------------------------------------------------------------
print("\n-- 5. Rectangle Rounded + AroundCurve --")
ctx_rnd = Ctx()
ctx_rnd.add_geometry(bridge.make_line((0, 0, 0), (0, 0, 10)), "ZLine")
ctx_rnd.undo.clear()
_crnd, msg_rnd, done_rnd = run_cmd(
    commands.RectangleCmd, ctx_rnd, ["AroundCurve", "Rounded", "ZLine_1", "0,0,4", "3,2,4", "0.5"]
)
check(done_rnd and len(ctx_rnd.model.objects()) == 2 and "R0.5" in (msg_rnd or ""),
      f"Rectangle AroundCurve + Rounded succeeds ({msg_rnd!r})")


# ---------------------------------------------------------------------------
# 6. Explicit refusals (zero Undo steps recorded)
# ---------------------------------------------------------------------------
print("\n-- 6. Explicit refusals --")
for cmd_cls, label, setup_fn, inputs, expected_sub in (
    (commands.RectangleCmd, "missing curve", lambda c: None,
     ["AroundCurve", "NoSuchCurve", "0,0,0", "2,2,0"], "no object named"),
    (commands.PlaneCmd, "non-curve object",
     lambda c: c.add_geometry(bridge.make_point((0, 0, 0)), "Pt"),
     ["AroundCurve", "Pt_1", "0,0,0", "2,2,0"], "not a curve"),
    (commands.RectangleCmd, "ambiguous circle center",
     lambda c: c.add_geometry(bridge.make_circle((0, 0, 0), 5.0), "Circ"),
     ["AroundCurve", "Circ_1", "0,0,0", "2,2,0"], "unique point"),
    (commands.RectangleCmd, "zero-area corner on axis",
     lambda c: c.add_geometry(bridge.make_line((0, 0, 0), (0, 0, 10)), "ZLine"),
     ["AroundCurve", "ZLine_1", "0,0,4", "3,0,4"], "no area"),
    (commands.PlaneCmd, "zero-area corner on tangent",
     lambda c: c.add_geometry(bridge.make_line((0, 0, 0), (0, 0, 10)), "ZLine"),
     ["AroundCurve", "ZLine_1", "0,0,4", "0,0,9"], "no area"),
):
    ctx_ref = Ctx()
    setup_fn(ctx_ref)
    before_count = len(ctx_ref.model.objects())
    ctx_ref.undo.clear()
    _cr, msg_ref, done_ref = (
        run_plane(ctx_ref, inputs) if cmd_cls is commands.PlaneCmd
        else run_cmd(cmd_cls, ctx_ref, inputs)
    )
    check(done_ref and expected_sub in (msg_ref or "").lower()
          and len(ctx_ref.model.objects()) == before_count
          and not ctx_ref.undo.can_undo,
          f"{cmd_cls.name} refuses {label} without document change ({msg_ref!r})")


print(f"\nSUMMARY: {checks - len(failures)}/{checks} passed (occt={_HAVE_OCCT})")
if failures:
    print("FAILURES:")
    for f in failures:
        print(f"  - {f}")
    sys.exit(1)
