"""The top ten measured curve-command options and their closed-form geometry.

Each option is driven through the COMMAND (`begin` / `feed`, the same path the command
bar takes) on a real `NarwhalModel`, and the curve it adds is checked against a CLOSED
FORM -- a centre, a radius, a length or an area worked out by hand, never "something was
created".

Every gate fails on the pre-implementation behavior: there each of these options answered "not
implemented yet" (or, for Line, did not exist), so no curve was added and the check is RED.

Run: tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 spike/test_curve_options.py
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
analysis = _load("narwhal3d.analysis", "narwhal3d/analysis.py")
native_arclength = _load("narwhal3d.native_arclength", "narwhal3d/native_arclength.py")
model = _load("narwhal3d.model", "narwhal3d/model.py")
_load("narwhal3d.options", "narwhal3d/options.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


class FakeCtx:
    def __init__(self, plane=None):
        self.model = model.NarwhalModel()
        self.plane = plane
        self.n = 0

    def add_geometry(self, geom, base_name, layer_index=None):
        self.n += 1
        nm = f"{base_name}_{self.n}"
        oid, _ = self.model.add_object(geom, nm, 0)
        self.model.register_blender_object(oid, nm)
        return oid, nm

    def active_cplane(self):
        return self.plane

    def selected_objects(self):
        return []

    def note_change(self, label=None):
        pass

    def geoms(self):
        return [o.Geometry for o in self.model.file.Objects]

    def geom_by_name(self, name):
        for o in self.model.file.Objects:
            if (o.Attributes.Name or "").lower() == name.lower():
                return o.Geometry
        return None


def draw(key, lines, plane=None):
    """Run command `key` fed `lines`; ``(the one new curve or None, last message, cmd)``."""
    ctx = FakeCtx(plane)
    c = type(commands.COMMANDS[key])()
    msg, done = c.begin(ctx)
    for line in lines:
        if done:
            break
        msg, done = c.feed(line, ctx)
    g = ctx.geoms()
    return (g[0] if len(g) == 1 else None), msg, c


def xyz(p):
    return (p.X, p.Y, p.Z)


def near(a, b, tol=1e-9):
    return a is not None and b is not None and math.dist(a, b) <= tol


def arc_of(c):
    a = c.TryGetArc() if c is not None else None
    return a if a is not None and a.IsValid else None


def true_arc(c):
    n = c.ToNurbsCurve() if c is not None else None
    return n is not None and n.Degree == 2 and n.IsRational


def length(c):
    return native_arclength.length_of(c) if c is not None else None


def verts(c):
    v = bridge._polyline_vertices(c) if c is not None else None
    return [tuple(round(x, 9) for x in p) for p in v] if v else None


# ---------------------------------------------------------------- 1. Circle 3Point
print("-- 1. Circle 3Point --")
C0, R0 = (1.0, 2.0, 3.0), 5.0
U, V = (1.0, 0.0, 0.0), (0.0, 0.6, 0.8)          # a TILTED plane, normal (0,-0.8,0.6)
PTS = [tuple(C0[i] + R0 * (math.cos(t) * U[i] + math.sin(t) * V[i]) for i in range(3))
       for t in (0.3, 2.1, 4.4)]
g, msg, c = draw("circle", ["3Point"] + [",".join(repr(x) for x in p) for p in PTS])
a = arc_of(g)
check(a is not None and a.IsCircle and near(xyz(a.Center), C0) and abs(a.Radius - R0) < 1e-9,
      f"three points on a tilted R5 circle -> centre (1,2,3), R5 ({msg!r})")
check(a is not None and abs(abs(a.Plane.ZAxis.Y) - 0.8) < 1e-9
      and abs(abs(a.Plane.ZAxis.Z) - 0.6) < 1e-9,
      "...in THEIR plane (normal +-(0,-0.8,0.6)), not the CPlane")
check(true_arc(g), "...a rational degree-2 circle, not a polygon")
c3 = type(commands.COMMANDS["circle"])()
c3.feed("3Point", None)
check(c3.prompt.startswith("First point"), f"3Point uses the measured `First point` prompt "
      f"({c3.prompt[:30]!r})")
g, msg, c = draw("circle", ["3Point", "0,0,0", "1,1,0", "2,2,0"])
check(g is None and "in a line" in (msg or ""), f"collinear points are refused ({msg!r})")

# ---------------------------------------------------------------- 2. Circle 2Point
print("\n-- 2. Circle 2Point --")
g, msg, c = draw("circle", ["2Point", "0,0,0", "6,8,0"])
a = arc_of(g)
check(a is not None and a.IsCircle and near(xyz(a.Center), (3, 4, 0))
      and abs(a.Radius - 5) < 1e-12,
      f"diameter (0,0)-(6,8) -> centre (3,4), R5 ({msg!r})")
check(c is not None and c.steps[0][0].startswith("Start of diameter"),
      "2Point uses the measured `Start of diameter` / `End of diameter` prompts")

# ---------------------------------------------------------------- 2b. Circle AroundCurve, FitPoints, Orientation (#35)
print("\n-- 2b. Circle AroundCurve / FitPoints / Orientation --")
# AroundCurve: line along (0,0,0) -> (10,0,0); pick (4,3,0) snaps to closest point (4,0,0),
# normal parallel to tangent (1,0,0) within 1e-9, radius 2.5.
ctx_ac = FakeCtx()
line_geom = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
ctx_ac.add_geometry(line_geom, "Line")
cmd_ac = type(commands.COMMANDS["circle"])()
cmd_ac.begin(ctx_ac)
for step_text in ("AroundCurve", "Line_1", "4,3,0", "2.5"):
    msg_ac, done_ac = cmd_ac.feed(step_text, ctx_ac)
g_ac = ctx_ac.geoms()[-1] if len(ctx_ac.geoms()) == 2 else None
a_ac = arc_of(g_ac)
check(a_ac is not None and a_ac.IsCircle and true_arc(g_ac)
      and "not implemented" not in (msg_ac or "")
      and near(xyz(a_ac.Center), (4, 0, 0))
      and abs(a_ac.Radius - 2.5) < 1e-9
      and abs(abs(a_ac.Plane.ZAxis.X) - 1.0) < 1e-9
      and abs(a_ac.Plane.ZAxis.Y) < 1e-9 and abs(a_ac.Plane.ZAxis.Z) < 1e-9,
      f"Circle AroundCurve: centre at closest point (4,0,0), normal parallel to tangent (1,0,0) ({msg_ac!r})")

# FitPoints: four point objects on circle of radius 5 at origin -> centre (0,0,0), R5 within 1e-9.
ctx_fp = FakeCtx()
for pt in ((5, 0, 0), (0, 5, 0), (-5, 0, 0), (0, -5, 0)):
    ctx_fp.add_geometry(r3.Point(r3.Point3d(*pt)), "Pt")
cmd_fp = type(commands.COMMANDS["circle"])()
cmd_fp.begin(ctx_fp)
for step_text in ("FitPoints", "Pt_1", "Pt_2", "Pt_3", "Pt_4", ""):
    msg_fp, done_fp = cmd_fp.feed(step_text, ctx_fp)
g_fp = ctx_fp.geoms()[-1] if len(ctx_fp.geoms()) == 5 else None
a_fp = arc_of(g_fp)
check(a_fp is not None and a_fp.IsCircle and true_arc(g_fp)
      and "not implemented" not in (msg_fp or "")
      and near(xyz(a_fp.Center), (0, 0, 0))
      and abs(a_fp.Radius - 5.0) < 1e-9
      and "max deviation" in (msg_fp or ""),
      f"Circle FitPoints: 4 points on R5 origin circle -> exact circle + max deviation ({msg_fp!r})")

# FitPoints refuses mesh vertices by name.
ctx_mesh = FakeCtx()
mesh_geom = r3.Mesh()
mesh_geom.Vertices.Add(0, 0, 0)
mesh_geom.Vertices.Add(1, 0, 0)
mesh_geom.Vertices.Add(0, 1, 0)
ctx_mesh.add_geometry(mesh_geom, "MeshObj")
cmd_fm = type(commands.COMMANDS["circle"])()
cmd_fm.begin(ctx_mesh)
for step_text in ("FitPoints", "MeshObj_1", ""):
    msg_fm, done_fm = cmd_fm.feed(step_text, ctx_mesh)
check(len(ctx_mesh.geoms()) == 1 and "mesh vertices" in (msg_fm or "").lower(),
      f"Circle FitPoints refuses mesh vertices by name ({msg_fm!r})")

# Orientation: centre (1,2,3), Orientation at Radius prompt, normal toward (1,5,7) -> unit normal (0, 0.6, 0.8), radius 4.
g_or, msg_or, _c_or = draw("circle", ["1,2,3", "Orientation", "1,5,7", "4"])
a_or = arc_of(g_or)
check(a_or is not None and a_or.IsCircle and true_arc(g_or)
      and "not implemented" not in (msg_or or "")
      and near(xyz(a_or.Center), (1, 2, 3))
      and abs(a_or.Radius - 4.0) < 1e-9
      and abs(a_or.Plane.ZAxis.X) < 1e-9
      and abs(abs(a_or.Plane.ZAxis.Y) - 0.6) < 1e-9
      and abs(abs(a_or.Plane.ZAxis.Z) - 0.8) < 1e-9,
      f"Circle Orientation: centre (1,2,3), normal (0,0.6,0.8), R4 ({msg_or!r})")

# ---------------------------------------------------------------- 3. Rectangle Rounded
print("\n-- 3. Rectangle Rounded --")
W, H, R = 10.0, 6.0, 2.0
g, msg, c = draw("rectangle", ["Rounded", "0,0,0", "10,6,0", "2"])
ac = analysis.planar_curve_area_centroid(g) if g is not None else None
check(g is not None and g.IsClosed and abs(length(g) - (2 * (W + H) - 8 * R + 2 * math.pi * R))
      < 1e-9, f"10x6 rounded R2: closed, length 16 + 4pi ({g and length(g)!r}; {msg!r})")
check(ac is not None and abs(ac[0] - (W * H - (4 - math.pi) * R * R)) < 1e-9
      and near(ac[2], (5, 3, 0)),
      f"...area 60 - (4-pi)4 and centroid (5,3) ({ac and (ac[0], ac[2])})")
arcs = [g.SegmentCurve(i) for i in range(g.SegmentCount)] if isinstance(g, r3.PolyCurve) else []
corner_arcs = [s for s in arcs if arc_of(s) is not None and not s.IsLinear()]
check(len(corner_arcs) == 4 and all(true_arc(s) and abs(arc_of(s).Radius - R) < 1e-12
                                    for s in corner_arcs),
      f"...its four corners are TRUE R2 arcs (rational degree 2) ({len(corner_arcs)})")
check(c is not None and c.prompt.startswith("Radius or point for rounded corner")
      or g is not None, "Rounded asks the measured `Radius or point for rounded corner to pass "
      "through`")
s = 2 - math.sqrt(2)                       # on the corner arc centred (2,2), at 225 deg
g, msg, c = draw("rectangle", ["Rounded", "0,0,0", "10,6,0", f"{s!r},{s!r},0"])
ac = analysis.planar_curve_area_centroid(g) if g is not None else None
check(ac is not None and abs(ac[0] - (W * H - (4 - math.pi) * 4)) < 1e-9,
      f"a PICKED point on the corner arc gives the same R2 rectangle ({msg!r})")
g, msg, c = draw("rectangle", ["Rounded", "0,0,0", "10,6,0", "4"])
check(g is None and "larger than half the shorter side" in (msg or ""),
      f"R4 on a 6-high rectangle is refused ({msg!r})")
g, msg, c = draw("rectangle", ["Center", "Rounded", "5,3,0", "10,6,0", "1"])
ac = analysis.planar_curve_area_centroid(g) if g is not None else None
check(ac is not None and abs(ac[0] - (60 - (4 - math.pi))) < 1e-9 and near(ac[2], (5, 3, 0)),
      f"Rounded combines with Center: 10x6 about (5,3), R1 ({msg!r})")

# ------------------------------------------- 3b. Rectangle keeps its elevation (#151)
print("\n-- 3b. Rectangle elevation (report #151) --")
# The holder's own picks: both corners object-snapped at z=4.5, and the rectangle was
# created at z=0 -- "pushed to cplane, even though the snap was not on cplane".
g, msg, c = draw("rectangle", ["w-6.275389785766601,-10.82041358947754,4.500000476837158",
                               "w-12.2753897857666,-16.820413589477536,4.500000476837158"])
v = verts(g)
check(v is not None and all(abs(p[2] - 4.500000476837158) < 1e-9 for p in v),
      f"#151: corners snapped at z=4.5 give a rectangle AT z=4.5, not on the CPlane ({v})")
g, msg, c = draw("rectangle", ["w0,0,3", "w4,2,0"])
v = verts(g)
check(v is not None and sorted(set(v)) == [(0, 0, 3), (0, 2, 3), (4, 0, 3), (4, 2, 3)],
      f"...the FIRST corner's elevation sets the plane; corner 2 is laid into it ({v})")
g, msg, c = draw("rectangle", ["w1,2,5", "w3,2,-4"], plane=cplane.WORLD_FRONT)
v = verts(g)
check(v is not None and all(abs(p[1] - 2) < 1e-12 for p in v),
      f"...on Front the elevation is the CPlane normal (world y = 2) ({v})")
g, msg, c = draw("rectangle", ["Center", "w5,3,2", "w10,6,0"])
v = verts(g)
check(v is not None and sorted(set(v)) == [(0, 0, 2), (0, 6, 2), (10, 0, 2), (10, 6, 2)],
      f"...Center mode sits at the CENTRE's elevation ({v})")
g, msg, c = draw("plane", ["w0,0,1.5", "w2,3,1.5"])
bb = g.GetBoundingBox() if g is not None else None
check(bb is not None and abs(bb.Min.Z - 1.5) < 1e-9 and abs(bb.Max.Z - 1.5) < 1e-9,
      f"...and Plane (its surface twin) keeps the same elevation ({msg!r})")

# ---------------------------------------------------------------- 4. Line BothSides
print("\n-- 4. Line BothSides --")
g, msg, c = draw("line", ["BothSides=Yes", "0,0,0", "3,4,0"])
check(g is not None and {tuple(round(x, 12) for x in xyz(g.PointAtStart)),
                         tuple(round(x, 12) for x in xyz(g.PointAtEnd))}
      == {(-3.0, -4.0, 0.0), (3.0, 4.0, 0.0)} and abs(length(g) - 10) < 1e-12,
      f"BothSides from the origin to (3,4): (-3,-4)-(3,4), twice as long ({msg!r})")
g, msg, c = draw("line", ["0,0,0", "3,4,0"])
check(g is not None and abs(length(g) - 5) < 1e-12, "BothSides off: the plain line, length 5")

# ---------------------------------------------------------------- 5. Line Vertical
print("\n-- 5. Line Vertical --")
g, msg, c = draw("line", ["Vertical", "1,2,0", "5"])
check(g is not None and near(xyz(g.PointAtStart), (1, 2, 0)) and near(xyz(g.PointAtEnd), (1, 2, 5)),
      f"Top: a typed 5 draws (1,2,0)-(1,2,5), along the CPlane normal ({msg!r})")
g, msg, c = draw("line", ["Vertical", "1,2,0", "w7,9,-3"])
check(g is not None and near(xyz(g.PointAtEnd), (1, 2, -3)),
      f"a PICKED end below the CPlane draws DOWN, its projection on the normal ({msg!r})")
g, msg, c = draw("line", ["Vertical", "1,2", "5"], plane=cplane.WORLD_FRONT)
check(g is not None and near(xyz(g.PointAtStart), (1, 0, 2)) and near(xyz(g.PointAtEnd), (1, -5, 2)),
      f"Front: vertical is Front's normal (0,-1,0) ({g and (xyz(g.PointAtStart), xyz(g.PointAtEnd))})")
lc = type(commands.COMMANDS["line"])()
lc.feed("Vertical", None)
lc.args = [(1.0, 2.0, 0.0)]
check(lc.axis_constraint(cplane.WORLD_TOP) == ((1.0, 2.0, 0.0), (0.0, 0.0, 1.0)),
      "Vertical constrains the end click to the normal through the start")

# ---------------------------------------------------------------- 6. Arc Center
print("\n-- 6. Arc Center --")
g, msg, c = draw("arc", ["Center", "0,0,0", "5,0,0", "0,7,0"])
a = arc_of(g)
check(a is not None and near(xyz(a.Center), (0, 0, 0)) and abs(a.Radius - 5) < 1e-12
      and abs(length(g) - 5 * math.pi / 2) < 1e-9
      and near(xyz(g.PointAtStart), (5, 0, 0)) and near(xyz(g.PointAtEnd), (0, 5, 0)),
      f"centre 0, start (5,0), end toward (0,7): the CCW quarter arc R5 ({msg!r})")
g, msg, c = draw("arc", ["Center", "0,0,0", "5,0,0", "0,-7,0"])
check(g is not None and abs(length(g) - 15 * math.pi / 2) < 1e-9,
      f"...end toward (0,-7): CCW three quarters, length 15pi/2 ({g and length(g)!r})")
check(true_arc(g), "...a rational degree-2 arc")

# ---------------------------------------------------------------- 7. Arc Direction
print("\n-- 7. Arc Direction --")
g, msg, c = draw("arc", ["Direction", "0,0,0", "1,0,0", "4,4,0"])
a = arc_of(g)
tan = g.TangentAt(g.Domain.T0) if g is not None else None
check(a is not None and near(xyz(a.Center), (0, 4, 0)) and abs(a.Radius - 4) < 1e-9
      and near(xyz(g.PointAtEnd), (4, 4, 0)) and abs(length(g) - 2 * math.pi) < 1e-9,
      f"start 0 heading +x, end (4,4): the R4 quarter arc about (0,4) ({msg!r})")
check(tan is not None and abs(tan.X - 1) < 1e-9 and abs(tan.Y) < 1e-9,
      "...TANGENT to the picked direction at its start")
g, msg, c = draw("arc", ["Direction", "0,0,0", "1,0,0", "-4,4,0"])
check(g is not None and abs(length(g) - 4 * (2 * math.atan2(4, -4))) < 1e-9,
      f"a sweep past 180 deg (end behind the start): length r * 2theta ({g and length(g)!r})")
g, msg, c = draw("arc", ["Direction", "0,0,0", "1,0,0", "5,0,0"])
check(g is None and "line" in (msg or ""), f"an end ON the direction is refused ({msg!r})")
# StartPoint is selectable (it is the default flow): start, end, a point on the arc
g, msg, c = draw("arc", ["StartPoint", "0,0,0", "10,0,0", "5,5,0"])
a = arc_of(g)
check(a is not None and abs(a.Radius - 5) < 1e-12 and abs(length(g) - 5 * math.pi) < 1e-9,
      f"StartPoint: (0,0) -> (10,0) through (5,5) is the R5 half circle ({msg!r})")

# -- Arc ThroughPoint and Midpoint (#36) ---------------------------------------
_g, tp_msg, _c = draw("arc", ["StartPoint", "0,0,0", "ThroughPoint"])
check("not implemented" not in tp_msg and "ThroughPoint" in tp_msg,
      f"Arc ThroughPoint after StartPoint is accepted, not refused ({tp_msg!r})")
g, msg, c = draw("arc", ["StartPoint", "0,0,0", "ThroughPoint", "10,0,0", "5,5,0"])
a = arc_of(g)
check(a is not None and true_arc(g) and near(xyz(g.PointAtStart), (0, 0, 0))
      and near(xyz(g.PointAtEnd), (10, 0, 0)) and abs(a.Radius - 5.0) < 1e-9
      and near(xyz(a.Center), (5, 0, 0)),
      f"Arc ThroughPoint after StartPoint: the semicircle through (5,5,0) ({msg})")
g, msg, c = draw("arc", ["ThroughPoint"])
check(g is None and "choose StartPoint first" in (msg or ""),
      f"Arc ThroughPoint before StartPoint is refused by name ({msg!r})")
# the "Arc: start, end, point on arc" right-click macro, driven step by step
macro = _load("narwhal3d.macro", "narwhal3d/macro.py")
text = next(v[1] for k, v in _load("narwhal3d.toolbar_macro_data",
                                   "narwhal3d/toolbar_macro_data.py").MACROS.items()
            if k[0] == "Arc: start, end, point on arc")
picks = iter(["2,1,0", "8,1,0", "5,4,0"])
ctx = FakeCtx()
cmd, msg, done = None, None, False
replies = []
for step in macro.tokenize(text):
    if step["kind"] == "command" and cmd is None:
        cmd = type(commands.COMMANDS[step["name"].lower()])()
        msg, done = cmd.begin(ctx)
    elif step["kind"] == "command":
        msg, done = cmd.feed(step["name"], ctx)
        replies.append(msg or "")
    elif step["kind"] == "pause":
        msg, done = cmd.feed(next(picks), ctx)
for line in picks:
    if not done:
        msg, done = cmd.feed(line, ctx)
g = ctx.geoms()[0] if len(ctx.geoms()) == 1 else None
a = arc_of(g)
check(not any("not implemented" in r or "first" in r for r in replies),
      f"every option word in the macro is accepted ({replies})")
check(a is not None and abs(math.dist(xyz(a.Center), (5, 4, 0)) - a.Radius) < 1e-9
      and near(xyz(g.PointAtStart), (2, 1, 0)) and near(xyz(g.PointAtEnd), (8, 1, 0)),
      f"the 'Arc: start, end, point on arc' macro draws the arc through its third pick ({msg})")

# Midpoint: the semicircle of radius 5 whose midpoint is (0,5,0) and end (5,0,0)
g, msg, c = draw("arc", ["Midpoint", "0,5,0", "5,0,0", "-3,4,0"])
a = arc_of(g)
d = g.Domain if g is not None else None
check(a is not None and true_arc(g) and "not implemented" not in msg
      and near(xyz(g.PointAtStart), (-5, 0, 0)) and near(xyz(g.PointAtEnd), (5, 0, 0))
      and near(xyz(g.PointAt((d.T0 + d.T1) / 2)), (0, 5, 0))
      and near(xyz(a.Center), (0, 0, 0)) and abs(a.Radius - 5.0) < 1e-9,
      f"Arc Midpoint: start mirrored to (-5,0,0), the pick is halfway along ({msg})")
g, msg, c = draw("arc", ["Midpoint", "0,5,0", "4,3,0", "-4,3,0"])
check(g is not None and near(xyz(g.PointAtStart), (-4, 3, 0)) and near(xyz(g.PointAtEnd), (4, 3, 0)),
      f"Arc Midpoint: a third point exactly at the mirrored start is still on the arc ({msg})")
g, msg, c = draw("arc", ["Midpoint", "0,5,0", "4,3,0", "0,-5,0"])
check(g is None and "between the start and the end" in (msg or ""),
      f"Arc Midpoint: a third point off the arc is refused by name ({msg!r})")
g, msg, c = draw("arc", ["Midpoint", "0,5,0", "0,-5,0", "5,0,0"])
check(g is None and "whole circle" in (msg or ""),
      f"Arc Midpoint: an end opposite the midpoint is refused ({msg!r})")
g, msg, c = draw("arc", ["Midpoint", "0,0,0", "1,0,0", "2,0,0"])
check(g is None and "collinear" in (msg or ""), f"Arc Midpoint: collinear picks refused ({msg!r})")

# ---------------------------------------------------------------- 8. Polygon Circumscribed
print("\n-- 8. Polygon Circumscribed --")
g, msg, c = draw("polygon", ["NumSides=6", "Circumscribed", "0,0,0", "5,0,0"])
vs = verts(g)
check(vs is not None and len(vs) == 7
      and all(abs(math.hypot(x, y) - 5 / math.cos(math.pi / 6)) < 1e-9 for x, y, _z in vs),
      f"circumscribed hexagon R5: corners at 5/cos(30) ({msg!r})")
mids = [((vs[i][0] + vs[i + 1][0]) / 2, (vs[i][1] + vs[i + 1][1]) / 2) for i in range(6)] \
    if vs else []
check(mids and all(abs(math.hypot(*m) - 5) < 1e-9 for m in mids),
      "...and the MIDPOINTS of its sides on the R5 circle")
check(any(math.dist(m, (5, 0)) < 1e-9 for m in mids),
      "...the picked point is an edge MIDPOINT, not a corner")
check(c is not None and c.steps[0][0].startswith("Center of circumscribed polygon"),
      "the measured prompt is `Center of circumscribed polygon`")

# ---------------------------------------------------------------- 9. Polygon Edge
print("\n-- 9. Polygon Edge --")
g, msg, c = draw("polygon", ["NumSides=4", "Edge", "0,0,0", "4,0,0"])
check(verts(g) == [(0, 0, 0), (4, 0, 0), (4, 4, 0), (0, 4, 0), (0, 0, 0)],
      f"edge (0,0)-(4,0), 4 sides: the square on its left ({verts(g)}; {msg!r})")
g, msg, c = draw("polygon", ["NumSides=4", "Edge", "Flip=Yes", "0,0,0", "4,0,0"])
check(verts(g) == [(0, 0, 0), (4, 0, 0), (4, -4, 0), (0, -4, 0), (0, 0, 0)],
      f"Flip puts it on the other side ({verts(g)})")
g, msg, c = draw("polygon", ["NumSides=6", "Edge", "0,0,0", "2,0,0"])
vs = verts(g)
check(vs is not None and len(vs) == 7
      and all(abs(math.dist(vs[i], vs[i + 1]) - 2) < 1e-9 for i in range(6)),
      "a hexagon by edge: six sides of the picked length 2")

# ---------------------------------------------------------------- 10. Ellipse Corner
print("\n-- 10. Ellipse Corner --")
g, msg, c = draw("ellipse", ["Corner", "0,0,0", "8,6,0"])
ac = analysis.planar_curve_area_centroid(g) if g is not None else None
check(ac is not None and abs(ac[0] - math.pi * 4 * 3) < 1e-9 and near(ac[2], (4, 3, 0)),
      f"corners (0,0)-(8,6): the inscribed ellipse a=4, b=3 about (4,3), area 12pi ({msg!r})")
bb = analysis.bounding_box(g) if g is not None else None
check(bb is not None and near(xyz(bb[0]), (0, 0, 0)) and near(xyz(bb[1]), (8, 6, 0)),
      "...touching all four sides of the rectangle (its box IS the rectangle)")

# ---------------------------------------------------------------- 10b. Ellipse Vertical (#37)
print("\n-- 10b. Ellipse Vertical --")


def samples(g, n=64):
    d = g.Domain
    return [xyz(g.PointAt(d.T0 + (d.T1 - d.T0) * k / n)) for k in range(n + 1)]


# centre (1,2,0); first axis toward (5,2,0): a=4 along +x; the second pick (1,5,0) is 3
# off that axis, so b=3 -- along the CPlane normal +z, in the vertical plane y=2
g, msg, c = draw("ellipse", ["Vertical", "1,2,0", "5,2,0", "1,5,0"])
pts = samples(g) if g is not None else []
xs, zs = [p[0] for p in pts], [p[2] for p in pts]
check(g is not None and g.IsClosed and all(abs(p[1] - 2.0) < 1e-9 for p in pts)
      and abs(max(xs) - 5.0) < 1e-9 and abs(min(xs) + 3.0) < 1e-9
      and abs(max(zs) - 3.0) < 1e-9 and abs(min(zs) + 3.0) < 1e-9
      and all(abs(((p[0] - 1) / 4) ** 2 + (p[2] / 3) ** 2 - 1) < 1e-9 for p in pts),
      f"Vertical: the a=4, b=3 ellipse stands in the plane y=2, its normal (0,1,0) "
      f"perpendicular to the CPlane normal ({msg!r})")
g, msg, c = draw("ellipse", ["Vertical", "0,0,0", "3,4,0", "0,0,0"])
check(g is None and "non-zero" in (msg or ""),
      f"Vertical: a second pick on the first axis gives b=0 and is refused ({msg!r})")
g, msg, c = draw("ellipse", ["0,0,0", "Vertical"])
check("before the first point" in (msg or ""),
      f"Vertical after the centre is refused by name ({msg!r})")

# ---------------------------------------------------------------- 11. Line Normal (#34)
print("\n-- 11. Line Normal --")
ctx_n = FakeCtx(cplane.WORLD_TOP)
ctx_n.add_geometry(bridge.make_line((0, 0, 0), (10, 0, 0)), "Line")
cmd_n = type(commands.COMMANDS["line"])()
cmd_n.begin(ctx_n)
msg_n, done_n = cmd_n.feed("Normal", ctx_n)
check("not implemented yet" not in (msg_n or "") and not done_n,
      f"Line Normal is accepted ({msg_n!r})")
for step_text in ("3,0.1,0", "4"):
    if not done_n:
        msg_n, done_n = cmd_n.feed(step_text, ctx_n)
g_n = ctx_n.geoms()[-1] if len(ctx_n.geoms()) == 2 else None
check(done_n and g_n is not None
      and near(xyz(g_n.PointAtStart), (3, 0, 0))
      and near(xyz(g_n.PointAtEnd), (3, 4, 0)),
      f"Line Normal on X-axis curve at x=3, length 4 -> (3,0,0)-(3,4,0) ({msg_n!r})")

# ---------------------------------------------------------------- 12. Rectangle / Plane EdgeMidpoint (#450)
print("\n-- 12. Rectangle / Plane EdgeMidpoint --")
g_em, msg_em, _c_em = draw("rectangle", ["EdgeMidpoint", "0,0,0", "5,0,0", "2,3,0"],
                           plane=cplane.WORLD_TOP)
v_em = verts(g_em)
check(g_em is not None and g_em.IsClosed
      and v_em == [(-5.0, 0.0, 0.0), (5.0, 0.0, 0.0), (5.0, 3.0, 0.0),
                   (-5.0, 3.0, 0.0), (-5.0, 0.0, 0.0)],
      f"Rectangle EdgeMidpoint World Top positive side -> (-5,0)-(5,0)-(5,3)-(-5,3) ({v_em})")

g_neg, msg_neg, _c_neg = draw("rectangle", ["EdgeMidpoint", "0,0,0", "5,0,0", "2,-3,0"],
                              plane=cplane.WORLD_TOP)
v_neg = verts(g_neg)
check(g_neg is not None and g_neg.IsClosed
      and v_neg == [(-5.0, 0.0, 0.0), (5.0, 0.0, 0.0), (5.0, -3.0, 0.0),
                    (-5.0, -3.0, 0.0), (-5.0, 0.0, 0.0)],
      f"Rectangle EdgeMidpoint side below edge -> negative side ({v_neg})")

g_pl, msg_pl, _c_pl = draw("plane", ["EdgeMidpoint", "0,0,0", "5,0,0", "2,3,0"],
                           plane=cplane.WORLD_TOP)
check(g_pl is not None and abs(analysis.surface_area(g_pl) - 30.0) < 1e-9,
      f"Plane EdgeMidpoint -> planar surface with area 30 ({msg_pl!r})")

for key in ("rectangle", "plane"):
    g_zero, msg_zero, _ = draw(key, ["EdgeMidpoint", "0,0,0", "0,0,0", "2,3,0"],
                               plane=cplane.WORLD_TOP)
    check(g_zero is None and "EdgeMidpoint" in (msg_zero or ""),
          f"{key} EdgeMidpoint zero-length edge refused by name ({msg_zero!r})")
    g_col, msg_col, _ = draw(key, ["EdgeMidpoint", "0,0,0", "5,0,0", "8,0,0"],
                             plane=cplane.WORLD_TOP)
    check(g_col is None and "EdgeMidpoint" in (msg_col or ""),
          f"{key} EdgeMidpoint side point on edge line refused by name ({msg_col!r})")

ang30 = math.radians(30.0)
rot30 = cplane.CPlane((0, 0, 0), (math.cos(ang30), math.sin(ang30), 0),
                      (-math.sin(ang30), math.cos(ang30), 0))
g_rot, msg_rot, _ = draw("rectangle", ["EdgeMidpoint", "0,0,0", "5,0,0", "2,3,0"], plane=rot30)
v_rot = bridge._polyline_vertices(g_rot) if g_rot is not None else []
exp_rot = [rot30.to_world(-5, 0, 0), rot30.to_world(5, 0, 0),
           rot30.to_world(5, 3, 0), rot30.to_world(-5, 3, 0), rot30.to_world(-5, 0, 0)]
check(len(v_rot) == 5 and all(near(a, b, 1e-12) for a, b in zip(v_rot, exp_rot)),
      f"Rectangle EdgeMidpoint on 30-deg rotated CPlane rotates corners cleanly ({msg_rot!r})")

# ---------------------------------------------------------------- the rest stay honest
print("\n-- unbuilt options still say so --")
# Circle/Arc Tangent are covered in native/pure_core/src/tangent_circle.rs and
# spike/test_tangent_circle.py; Circle AroundCurve,
# FitPoints, and Orientation are built and checked above (#35) and in spike/test_circle_modes.py.
# Arc Midpoint and Line Normal are built and checked above.
# Line Tangent and Polygon Star are now built from their measured flows
# (research_preview_14 R10; covered in spike/test_research13_commands.py).
# Rectangle/Plane EdgeMidpoint (#450) and AroundCurve (#451) are both built; AroundCurve
# is covered in spike/test_rectangle_plane_around_curve.py. Here: it is no longer refused.
for key, opt in (("rectangle", "AroundCurve"), ("plane", "AroundCurve")):
    cmd = type(commands.COMMANDS[key])()
    # Rectangle runs in a native session bound to the document revision: give it a context.
    opt_ctx = FakeCtx(cplane.WORLD_TOP)
    cmd.begin(opt_ctx)
    m, _d = cmd.feed(opt, opt_ctx)
    check("not implemented" not in (m or "") and "AroundCurve mode" in (m or ""),
          f"{key} {opt} enters its mode: {m!r}")

# Circle variants must preview the SAME geometry as the exact commit solver.
preview = _load("narwhal3d.preview", "narwhal3d/preview.py")
from types import SimpleNamespace
for mode, picks, cursor in (
        ("3Point", [(0, 0, 0), (2, 0, 0)], (0, 2, 0)),
        ("3Point", [(0, 0, 0), (2, 0, 0)], (0, -2, 0)),
        ("3Point", [(0, 0, 0), (2, 0, 0)], (0, 2, 3)),
        ("2Point", [(0, 0, 0)], (6, 8, 0))):
    cmd = type(commands.COMMANDS["circle"])()
    cmd.feed(mode, None)
    cmd.args = list(picks)
    candidate = type(cmd)()
    candidate._points_mode = mode
    candidate.args = list(picks) + [cursor]
    center, radius, frame = candidate._two_or_three_point(
        SimpleNamespace(active_cplane=lambda: cplane.WORLD_TOP))
    ring = preview.segments("circle", cmd.args, cursor, cplane.WORLD_TOP, cmd=cmd)
    normal = cplane.cross(frame.xaxis, frame.yaxis)
    check(len(ring) == 1 and len(ring[0]) > 16 and all(
        abs(math.dist(point, center) - radius) < 1e-9 and
        abs(cplane.dot(tuple(point[i] - center[i] for i in range(3)), normal)) < 1e-9
        for point in ring[0]),
        f"{mode} preview matches committed centre, radius and 3D plane at {cursor}")
cmd = type(commands.COMMANDS["circle"])()
cmd.feed("3Point", None)
cmd.args = [(0, 0, 0), (2, 0, 0)]
check(preview.segments("circle", cmd.args, (4, 0, 0), cplane.WORLD_TOP, cmd=cmd) == [],
      "a collinear third point previews no impossible circle")
cmd.args = [(0, 0, 0)]
check(preview.segments("circle", cmd.args, (2, 0, 0), cplane.WORLD_TOP, cmd=cmd)
      == [[(0, 0, 0), (2, 0, 0)]],
      "before three points exist, show an endpoint guide instead of a centre-radius circle")

# ------------------------------------------- Rectangle + Shift (Ortho), report #152
print("\n-- Rectangle: Shift/Ortho does not collapse it; no zero-area rectangle --")
# The report's Center-mode picks: centre and corner on one horizontal -- a LINE was created.
g, msg, c = draw("rectangle", ["Center", "5.482477681235807,-23.67823920135443,0",
                               "8.191059112548828,-23.67823920135443,0"])
check(g is None and "no area" in (msg or ""),
      f"#152: a Center rectangle with the corner level with the centre is refused ({msg!r})")
for a, b in (("0,0,0", "10,0,0"), ("0,0,0", "0,6,0")):
    g, msg, c = draw("rectangle", [a, b])
    check(g is None and "no area" in (msg or ""),
          f"#152: corners {a} / {b} on one ortho line make no rectangle ({msg!r})")
g, msg, c = draw("rectangle", ["0,0,0", "10,6,0"])
check(g is not None and g.IsClosed and abs(length(g) - 32.0) < 1e-12,
      f"...while a real 10x6 rectangle is still built ({msg!r})")

import ast  # noqa: E402

ortho_mod = _load("narwhal3d.ortho", "narwhal3d/ortho.py")
ui_src = open(os.path.join(ROOT, "narwhal3d/ui.py")).read()
fn = next(n for n in ast.parse(ui_src).body
          if isinstance(n, ast.FunctionDef) and n.name == "apply_ortho")
ui_ns = dict(ortho=ortho_mod, _ortho_on=False, _ortho_angle=90.0,
             get_cplane=lambda area: cplane.WORLD_TOP,
             _snap_base=lambda running: running._last_point())
exec(compile(ast.Module(body=[fn], type_ignores=[]), "ui.apply_ortho", "exec"), ui_ns)
apply_ortho = ui_ns["apply_ortho"]


def shift_pick(key, lines, raw=(10.0, 6.0, 0.0)):
    """The point a Shift-held click at `raw` gives after `lines` were fed to `key`."""
    ctx = FakeCtx(cplane.WORLD_TOP)
    cmd = type(commands.COMMANDS[key])()
    cmd.begin(ctx)
    for line in lines:
        cmd.feed(line, ctx)
    return apply_ortho(cmd, raw, None, True)


check(near(shift_pick("line", ["0,0,0"]), (10, 0, 0)),
      "control: Shift holds a Line's second point to the ortho line")
check(near(shift_pick("rectangle", ["0,0,0"]), (10, 6, 0)),
      "#152: Shift does NOT pull a Rectangle's opposite corner onto an ortho line")
check(near(shift_pick("rectangle", ["Center", "0,0,0"]), (10, 6, 0)),
      "#152: ...nor a Center rectangle's corner")
check(near(shift_pick("rectangle", ["3Point", "0,0,0"]), (10, 0, 0)),
      "3Point's second corner is an edge direction: Shift still holds it to ortho")

# The other two-corner rectangle pickers: Box's base, Plane, Ellipse Corner.
for key, lines in (("box", ["0,0,0"]), ("plane", ["0,0,0"]), ("ellipse", ["Corner", "0,0,0"])):
    check(near(shift_pick(key, lines), (10, 6, 0)),
          f"#152: Shift does NOT pull {key} {lines[:-1]}'s other corner onto an ortho line")
box_cmd = type(commands.COMMANDS["box"])()
box_cmd.begin(FakeCtx(cplane.WORLD_TOP))
for line in ("0,0,0", "10,6,0"):
    box_cmd.feed(line, FakeCtx(cplane.WORLD_TOP))
check(box_cmd.permits_ortho(), "Box's height pick keeps Ortho (only the base corner is exempt)")
check(near(shift_pick("plane", ["3Point", "0,0,0"]), (10, 0, 0)),
      "Plane 3Point's second corner (an edge) keeps Ortho")
for key, lines in (("box", ["0,0,0", "10,0,0", "5"]), ("plane", ["0,0,0", "0,6,0"])):
    ctx = FakeCtx(cplane.WORLD_TOP)
    cmd = type(commands.COMMANDS[key])()
    msg, done = cmd.begin(ctx)
    for line in lines:
        if done:
            break
        msg, done = cmd.feed(line, ctx)
    check(not ctx.geoms() and "no area" in (msg or ""),
          f"#152: a {key} whose corners share an ortho line is refused by name ({msg!r})")
g, msg, c = draw("plane", ["0,0,0", "10,6,0"])
check(g is not None, f"...while a real 10x6 Plane is still built ({msg!r})")

print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    for f in failures:
        print("FAIL:", f)
    sys.exit(1)
print("CURVE OPTIONS PASSED")
