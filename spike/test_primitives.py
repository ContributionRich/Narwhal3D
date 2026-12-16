"""Exact Torus, Ellipsoid, TruncatedCone, Tube, and Pyramid tests.

Every gate uses an OCCT master face-type count and a closed-form volume:

    torus           ONE TORUS face           2 pi^2 R r^2
    ellipsoid       ONE BSPLINE face         4/3 pi a b c   (OCCT has no ellipsoid type)
    truncated cone  {CONE 1, PLANE 2}        pi h (R^2 + R r + r^2) / 3
    tube            {CYLINDER 2, PLANE 2}    pi h (R^2 - r^2)
    pyramid         {PLANE n+1}              A_base h / 3

Placement is checked in a ROTATED CPlane (Front), where a wrong axis cannot hide.

"""
import importlib.util
import math
import os
import sys
import tempfile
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
from narwhal3d import kernel  # noqa: E402
from narwhal3d.kernel import occt_backend as ob  # noqa: E402

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


for key in ("torus", "ellipsoid", "truncatedcone", "tube", "pyramid", "truncatedpyramid"):
    check(key in commands.COMMANDS, f"{key!r} is a registered command")
for fn in ("make_torus", "make_ellipsoid", "make_truncated_cone", "make_tube", "make_pyramid",
           "make_truncated_pyramid"):
    check(hasattr(bridge, fn), f"bridge.{fn} exists")
if failures or not ob.available():
    print(f"\n{checks - len(failures)}/{checks} checks passed")
    sys.exit(1 if failures else 0)


def rel(a, b):
    return abs(a - b) / abs(b)


def solid(g, types_, volume, tol=1e-12, label=""):
    m = kernel.master_of(g) if g is not None else None
    ok = (m is not None and ob.is_airtight(m) and ob.face_types(m) == types_
          and rel(ob.volume(m), volume) < tol and kernel.honesty_problem(g) is None
          and bool(kernel.recipe_of(g)))
    check(ok, f"{label}: {types_}, airtight, honest, volume {volume:.9f} "
              f"({m is not None and ob.face_types(m)}, {m is not None and ob.volume(m)!r})")
    return m


def bb(m):
    lo, hi = ob.tight_bbox(m)
    return tuple(round(c, 6) + 0.0 for c in lo + hi)


def area(m):
    from OCP.BRepGProp import BRepGProp
    from OCP.GProp import GProp_GProps
    props = GProp_GProps()
    BRepGProp.SurfaceProperties_s(m, props, 1e-9)
    return props.Mass()


FRONT = cplane.WORLD_FRONT          # x = world X, y = world Z, normal = world -Y
C = (1.0, 2.0, 3.0)

print("\n-- the producers, in the FRONT CPlane at (1, 2, 3) --")
m = solid(bridge.make_torus(C, 5.0, 1.5, FRONT), {"TORUS": 1}, 2 * math.pi ** 2 * 5 * 1.5 ** 2,
          label="torus R5 r1.5")
check(m is not None and bb(m) == (-5.5, 0.5, -3.5, 7.5, 3.5, 9.5),
      f"...lying in the Front plane: y spans only 2 r about y = 2 ({m is not None and bb(m)})")
m = solid(bridge.make_ellipsoid(C, 3.0, 2.0, 1.0, FRONT), {"BSPLINE": 1},
          4 / 3 * math.pi * 6, tol=1e-8, label="ellipsoid 3 x 2 x 1")
check(m is not None and bb(m) == (-2.0, 1.0, 1.0, 4.0, 3.0, 5.0),
      f"...a = 3 along world X, b = 2 along world Z, c = 1 along the normal (y) "
      f"({m is not None and bb(m)})")
m = solid(bridge.make_truncated_cone(C, 3.0, 1.0, 4.0, FRONT), {"CONE": 1, "PLANE": 2},
          math.pi * 4 * (9 + 3 + 1) / 3, label="truncated cone R3 r1 h4")


def open_truncated_cone_problem(g, base_radius, top_radius, height):
    """Why `g` is not the open truncated cone it should be, else None. Expected values are
    closed forms: ONE conical face, never a solid, lateral area
    pi (R + r) sqrt(h^2 + (R - r)^2), and exactly two naked circular boundaries of radius R
    and r whose centres are `height` apart."""
    m = kernel.master_of(g)
    if m is None or not kernel.recipe_of(g) or kernel.honesty_problem(g) is not None:
        return "no honest master with a recipe"
    if ob.face_types(m) != {"CONE": 1} or ob.is_airtight(m) or g.IsSolid:
        return f"not one open cone face ({ob.face_types(m)})"
    want = math.pi * (base_radius + top_radius) * math.hypot(height, base_radius - top_radius)
    if rel(area(m), want) > 1e-9:
        return f"lateral area {area(m)!r} != {want!r}"
    def circle_through(p, q, r):
        """Centre and radius of the circle through three points in space (exact)."""
        a = [q[i] - p[i] for i in range(3)]
        b = [r[i] - p[i] for i in range(3)]
        n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
        n2 = sum(c * c for c in n)
        aa, bb_ = sum(c * c for c in a), sum(c * c for c in b)
        t = [(bb_ * (n[1] * a[2] - n[2] * a[1]) + aa * (b[1] * n[2] - b[2] * n[1])) / (2 * n2),
             (bb_ * (n[2] * a[0] - n[0] * a[2]) + aa * (b[2] * n[0] - b[0] * n[2])) / (2 * n2),
             (bb_ * (n[0] * a[1] - n[1] * a[0]) + aa * (b[0] * n[1] - b[1] * n[0])) / (2 * n2)]
        centre = tuple(p[i] + t[i] for i in range(3))
        return math.dist(centre, p), centre

    rims = []
    for e in g.Edges:
        curve = e.ToNurbsCurve()
        if curve.IsClosed:
            t0, t1 = curve.Domain.T0, curve.Domain.T1
            three = [curve.PointAt(t0 + (t1 - t0) * k / 3) for k in range(3)]
            rims.append(circle_through(*[(p.X, p.Y, p.Z) for p in three]))
    if len(rims) != 2:
        return f"expected two naked circular boundaries, found {len(rims)}"
    rims.sort()
    if (abs(rims[0][0] - top_radius) > 1e-9 or abs(rims[1][0] - base_radius) > 1e-9
            or abs(math.dist(rims[0][1], rims[1][1]) - height) > 1e-9):
        return f"boundary circles are not R={base_radius}, r={top_radius}, {height} apart: {rims}"
    return None


g = bridge.make_truncated_cone((0.0, 0.0, 0.0), 3.0, 1.0, 4.0, solid=False)
problem = open_truncated_cone_problem(g, 3.0, 1.0, 4.0)
check(problem is None, f"open truncated cone R3 r1 h4: one CONE face, two naked circles, "
                       f"area 8 sqrt(5) pi, not a solid ({problem})")
check(kernel.recipe_of(g)["kind"] == "revolve", "...its recipe is the revolve of its profile line")
g = bridge.make_truncated_cone(C, 3.0, 1.0, 4.0, FRONT, solid=False)
m = kernel.master_of(g)
problem = open_truncated_cone_problem(g, 3.0, 1.0, 4.0)
check(problem is None and m is not None and bb(m) == (-2.0, -2.0, 0.0, 4.0, 2.0, 6.0),
      f"...its height runs along the Front normal (-Y): y from 2 down to -2 "
      f"({m is not None and bb(m)})")
solid(bridge.make_tube(C, 1.0, 3.0, 4.0, FRONT), {"CYLINDER": 2, "PLANE": 2},
      math.pi * 4 * (9 - 1), label="tube 3 / 1, h4 (either radius may be the outer)")
area5 = 5 / 2 * 4 * math.sin(2 * math.pi / 5)
solid(bridge.make_pyramid(C, 2.0, 5, 3.0, True, FRONT), {"PLANE": 6}, area5 * 3 / 3,
      label="pentagonal pyramid, inscribed r2, h3")
solid(bridge.make_pyramid(C, 2.0, 4, -3.0, False), {"PLANE": 5}, 16 * 3 / 3,
      label="square pyramid, circumscribed r2 (side 4), pointing DOWN")
# TruncatedPyramid: square frustum (NumSides=4, inscribed r1=sqrt(2) -> side 2, area 4;
# top r2=sqrt(2)/2 -> side 1, area 1; height 3 -> volume 3/3*(4+1+2) = 7 exactly).
_tp_sq = bridge.make_truncated_pyramid(C, math.sqrt(2.0), math.sqrt(2.0) / 2.0, 4, 3.0, True,
                                       FRONT)
solid(_tp_sq, {"PLANE": 6}, 7.0, tol=1e-9,
      label="square truncated pyramid, inscribed r1=sqrt(2), r2=sqrt(2)/2, h3 (volume 7)")
# NumSides=5 with Circumscribed: base side midpoints lie on the radius circle.
_tp_pent = bridge.make_truncated_pyramid((0.0, 0.0, 0.0), 2.0, 1.0, 5, 3.0, False)
_a1_5 = 5.0 * 4.0 * math.tan(math.pi / 5.0)
_a2_5 = 5.0 * 1.0 * math.tan(math.pi / 5.0)
_v_pent = 3.0 / 3.0 * (_a1_5 + _a2_5 + math.sqrt(_a1_5 * _a2_5))
_m_pent = solid(_tp_pent, {"PLANE": 7}, _v_pent, tol=1e-9,
                label="pentagonal truncated pyramid, circumscribed r1=2, r2=1, h3")
_pent_verts, _pent_faces, _pent_edges = ob.planar_polyhedron(_m_pent)
_base_pts = [p for p in _pent_verts if abs(p[2]) < 1e-9]
_base_pts.sort(key=lambda p: math.atan2(p[1], p[0]))
_mid_radii = [math.hypot(0.5 * (_base_pts[i][0] + _base_pts[(i + 1) % 5][0]),
                         0.5 * (_base_pts[i][1] + _base_pts[(i + 1) % 5][1]))
              for i in range(5)]
check(len(_base_pts) == 5 and all(abs(r - 2.0) < 1e-9 for r in _mid_radii),
      f"TruncatedPyramid NumSides=5 Circumscribed: base side midpoints lie on r=2 ({_mid_radii})")
# Equal radii (prism) is allowed and still {PLANE: n+2}.
solid(bridge.make_truncated_pyramid(C, math.sqrt(2.0), math.sqrt(2.0), 4, 3.0, True, FRONT),
      {"PLANE": 6}, 4.0 * 3.0, tol=1e-9,
      label="truncated pyramid with equal radii (square prism, volume 12)")
# Solid=No: {PLANE: 4} for square base, open (not airtight), no base or top face.
_tp_open = bridge.make_truncated_pyramid(C, math.sqrt(2.0), math.sqrt(2.0) / 2.0, 4, 3.0, True,
                                         FRONT, solid=False)
_m_tp_open = kernel.master_of(_tp_open)
check(_m_tp_open is not None and ob.face_types(_m_tp_open) == {"PLANE": 4}
      and not ob.is_airtight(_m_tp_open) and ob.is_valid(_m_tp_open)
      and kernel.honesty_problem(_tp_open) is None
      and (kernel.recipe_of(_tp_open) or {}).get("open") is True,
      f"make_truncated_pyramid(solid=False): 4 side planes, open "
      f"({_m_tp_open is not None and ob.face_types(_m_tp_open)})")

print("\n-- refused by name --")
for fn, args, words in ((bridge.make_torus, (C, 2.0, 2.0), "spindle"),
                        (bridge.make_truncated_cone, (C, 2.0, 2.0, 3.0), "DIFFERENT"),
                        (bridge.make_tube, (C, 2.0, 2.0, 3.0), "inner radius < outer"),
                        (bridge.make_ellipsoid, (C, 1.0, 0.0, 1.0), "positive"),
                        (bridge.make_pyramid, (C, 1.0, 2, 1.0), "at least 3 sides"),
                        (bridge.make_truncated_pyramid, (C, 2.0, 0.0, 4, 3.0), "Pyramid"),
                        (bridge.make_truncated_pyramid, (C, 2.0, -1.0, 4, 3.0), "positive"),
                        (bridge.make_truncated_pyramid, (C, -2.0, 1.0, 4, 3.0), "positive"),
                        (bridge.make_truncated_pyramid, (C, 2.0, 1.0, 2, 3.0), "at least 3 sides"),
                        (bridge.make_truncated_pyramid, (C, 2.0, 1.0, 4, 0.0), "non-zero")):
    try:
        fn(*args)
        ok, msg = False, "no error"
    except ValueError as e:
        ok, msg = words in str(e), str(e)
    check(ok, f"{fn.__name__}{args[1:]} ({msg!r})")


class Ctx:
    def __init__(self, plane=None):
        self.model = model.NarwhalModel()
        self.added = []
        self.plane = plane

    def add_geometry(self, geom, base_name, layer_index=None):
        nm = f"{base_name}{len(self.added) + 1}"
        self.model.add_object(geom, nm, 0)
        self.added.append(geom)
        return nm, nm

    def geom_by_name(self, name):
        return None

    def object_by_name(self, name):
        return None

    def selected_objects(self):
        return []

    def active_cplane(self):
        return self.plane

    def note_change(self, label=None):
        pass


def run(key, lines, plane=None):
    ctx = Ctx(plane)
    c = type(commands.COMMANDS[key])()
    msg, done = c.begin(ctx)
    last = msg
    for line in lines:
        if done:
            break
        msg, done = c.feed(line, ctx)
        last = msg or last
    g = ctx.added[0] if ctx.added else None
    return g, (kernel.master_of(g) if g is not None else None), last, c


print("\n-- the COMMANDS, typed numbers --")
g, m, msg, c = run("torus", ["0,0,0", "5", "1.5"])
solid(g, {"TORUS": 1}, 2 * math.pi ** 2 * 5 * 1.5 ** 2, label=f"Torus 5 / 1.5 ({msg})")
g, m, msg, c = run("ellipsoid", ["0,0,0", "3,0,0", "2", "1"])
solid(g, {"BSPLINE": 1}, 4 / 3 * math.pi * 6, tol=1e-8, label=f"Ellipsoid 3/2/1 ({msg})")
g, m, msg, c = run("truncatedcone", ["0,0,0", "3", "4", "1"])
solid(g, {"CONE": 1, "PLANE": 2}, math.pi * 4 * 13 / 3, label=f"TruncatedCone ({msg})")
g, m, msg, c = run("truncatedcone", ["Solid=No", "0,0,0", "3", "4", "1"])
problem = open_truncated_cone_problem(g, 3.0, 1.0, 4.0) if g is not None else "nothing was built"
check(problem is None and c.opt.get("Solid") is False,
      f"TruncatedCone Solid=No: the open lateral face, the option stays No ({problem}; {msg})")
g, m, msg, c = run("tube", ["0,0,0", "3", "1", "4"])
solid(g, {"CYLINDER": 2, "PLANE": 2}, math.pi * 4 * 8, label=f"Tube ({msg})")
# MEASURED (research_preview_14 P02): a typed corner radius LOCKS and keeps the prompt;
# Enter accepts it at the default rotation.
g, m, msg, c = run("pyramid", ["NumSides=6", "0,0,0", "2", "", "3"])
area6 = 6 / 2 * 4 * math.sin(2 * math.pi / 6)
solid(g, {"PLANE": 7}, area6 * 3 / 3, label=f"Pyramid NumSides=6 ({msg})")

# MEASURED (research_all_13 notes 173 / 174): the reference CAD application's prompt wording.
for key, want in (("truncatedcone", ["Base of truncated cone", "Radius at base",
                                      "Top of truncated cone", "Radius at top"]),
                  ("tube", ["Base of tube", "Radius", "Radius", "End of tube"])):
    got = [p.rstrip(":") for p, _k in type(commands.COMMANDS[key])().steps]
    check(got == want, f"{key} prompts are the reference CAD application's ({got})")

# MEASURED (research_all_13 note 119): the reference CAD application Pyramid Solid=No with centre 0, corner 2,
# apex 4 is ONE "open polysurface with 5 surfaces" -- the five sides, no base.
g, m, msg, c = run("pyramid", ["Solid=No", "0,0,0", "2,0,0", "4"])
check(m is not None and ob.face_types(m) == {"PLANE": 5} and not ob.is_airtight(m)
      and ob.is_valid(m) and kernel.honesty_problem(g) is None
      and (kernel.recipe_of(g) or {}).get("open") is True,
      f"Pyramid Solid=No: an OPEN exact polysurface of 5 planes, no base ({msg}; "
      f"{m is not None and ob.face_types(m)}, airtight={m is not None and ob.is_airtight(m)})")
check(c.opt.get("Solid") is False, "Pyramid Solid=No: the option stays No")
open_pyr = bridge.make_pyramid(C, 2.0, 4, 3.0, True, FRONT, solid=False)
mo = kernel.master_of(open_pyr)
check(mo is not None and ob.face_types(mo) == {"PLANE": 4} and not ob.is_airtight(mo),
      "make_pyramid(solid=False): 4 sides of a square pyramid, open")
g, m, msg, c = run("truncatedpyramid",
                   ["NumSides=4", "0,0,0", str(math.sqrt(2.0)), "", "3",
                    str(math.sqrt(2.0) / 2.0)])
solid(g, {"PLANE": 6}, 7.0, tol=1e-9, label=f"TruncatedPyramid NumSides=4 ({msg})")
g, m, msg, c = run("truncatedpyramid",
                   ["NumSides=4", "Solid=No", "0,0,0", "1,1,0", "3", "0.5,0.5,3"])
check(m is not None and ob.face_types(m) == {"PLANE": 4} and not ob.is_airtight(m)
      and ob.is_valid(m) and kernel.honesty_problem(g) is None
      and c.opt.get("Solid") is False,
      f"TruncatedPyramid Solid=No + picked top radius from top centre ({msg}; "
      f"{m is not None and ob.face_types(m)})")
g, m, msg, c = run("truncatedpyramid", ["NumSides=4", "0,0,0", "1,1,0", "3", "0.5,0.5,3"])
solid(g, {"PLANE": 6}, 7.0, tol=1e-9,
      label=f"TruncatedPyramid picked corner & picked top radius ({msg})")
g, m, msg, c = run("truncatedpyramid", ["NumSides=4", "0,0,0", "2", "", "3", "0"])
check(g is None and "Pyramid" in (msg or ""),
      f"TruncatedPyramid top radius 0 refused with pointer to Pyramid ({msg!r})")

print("\n-- Box: the prompts and Enter = width (MEASURED research_all_13 #013) --")
check([p for p, _k in type(commands.COMMANDS["box"])().steps]
      == ["First corner of base:", "Other corner of base or length:",
          "Height. Press Enter to use width:"], "Box prompts")
check(type(commands.COMMANDS["point"])().prompt == "Location of point object:",
      "Point's prompt (MEASURED research_all_13 #108)")
check(type(commands.COMMANDS["sphere"])().steps[0][0] == "Center of sphere:",
      "Sphere's centre prompt (MEASURED research_all_13 #165)")
g, m, msg, c = run("box", ["0,0,0", "3,5,0", ""])
box_bb = g.GetBoundingBox() if g is not None else None
box_hi = (box_bb.Max.X, box_bb.Max.Y, box_bb.Max.Z) if box_bb is not None else None
check(box_hi is not None and max(abs(a - b) for a, b in zip(box_hi, (3, 5, 5))) < 1e-9,
      f"Enter at the height uses the width: a 3 x 5 base -> height 5 ({msg}; {box_hi})")
g, m, msg, c = run("cylinder", ["1,2,0", "2", "5"])
cyl_bb = g.GetBoundingBox() if g is not None else None
cyl = ((cyl_bb.Min.X, cyl_bb.Min.Y, cyl_bb.Min.Z, cyl_bb.Max.X, cyl_bb.Max.Y, cyl_bb.Max.Z)
       if cyl_bb is not None else None)
check(cyl is not None and max(abs(a - b) for a, b in zip(cyl, (-1, 0, 0, 3, 4, 5))) < 1e-9,
      f"native Cylinder publishes r=2 h=5 at (1,2,0) ({msg}; {cyl})")
# 10 tells the two formulas apart (10 / 2pi and sqrt(10 / pi)); 4pi gives r = 2 under both.
for size_mode, typed, radius in (("Circumference", 10.0, 1.5915494309189533),
                                 ("Area", 10.0, 1.7841241161527712)):
    # #222: Circumference/Area are native size modes (r = C / 2pi, r = sqrt(A / pi)); the
    # command never falls back to the Python compatibility path for them.
    g, m, msg, c = run("cylinder", ["1,2,0", size_mode, repr(typed), "5"])
    cyl_bb = g.GetBoundingBox() if g is not None else None
    cyl = ((cyl_bb.Min.X, cyl_bb.Min.Y, cyl_bb.Min.Z, cyl_bb.Max.X, cyl_bb.Max.Y, cyl_bb.Max.Z)
           if cyl_bb is not None else None)
    check(cyl is not None and not c._compat_mode
          and max(abs(a - b) for a, b in zip(cyl, (1 - radius, 2 - radius, 0, 1 + radius, 2 + radius, 5))) < 1e-9,
          f"native Cylinder {size_mode}={typed:g} publishes r={radius:.6f} h=5 ({msg}; {cyl})")

print("\n-- Pyramid's typed-radius lock (MEASURED research_preview_14 P02) --")
ctx = Ctx()
c = type(commands.COMMANDS["pyramid"])()
c.begin(ctx)
c.feed("0,0,0", ctx)
msg, done = c.feed("2", ctx)
check(not done and c.step_index == 1 and c.prompt.startswith("Corner of pyramid")
      and c._locked_radius == 2.0, f"a typed radius keeps the corner prompt ({c.prompt!r})")
c.feed("0,5,0", ctx)
msg, done = c.feed("3", ctx)
m = kernel.master_of(ctx.added[0]) if ctx.added else None
lo_hi = bb(m) if m is not None else None
check(done and m is not None and lo_hi[4] == 2.0 and rel(ob.volume(m), area5 * 3 / 3) < 1e-12,
      f"the next pick sets only the rotation: a corner on +y at radius 2 ({lo_hi})")

print("\n-- the COMMANDS, PICKED points --")
g, m, msg, c = run("torus", ["0,0,0", "5", "6,0,2"])
check(m is not None and rel(ob.volume(m), 2 * math.pi ** 2 * 5 * 5) < 1e-12,
      f"Torus: a picked second radius is its DISTANCE FROM THE BASE CIRCLE: (6,0,2) is "
      f"hypot(1, 2) = sqrt 5 from it ({m is not None and ob.volume(m)!r})")
g, m, msg, c = run("ellipsoid", ["0,0,0", "2,2,0", "1", "1"])
check(m is not None and bb(m)[3] - bb(m)[0] > 3.9 and rel(ob.volume(m), 4 / 3 * math.pi *
                                                          math.sqrt(8)) < 1e-8,
      f"Ellipsoid: the picked first axis (2,2) sets a = sqrt 8 AND the direction (the ellipsoid "
      f"is turned 45 degrees) ({m is not None and bb(m)})")
g, m, msg, c = run("truncatedcone", ["0,0,0", "3", "4", "1.5,0,4"])
check(m is not None and rel(ob.volume(m), math.pi * 4 * (9 + 4.5 + 2.25) / 3) < 1e-12,
      f"TruncatedCone: a picked end radius is measured from the END circle's centre, 1.5 "
      f"({m is not None and ob.volume(m)!r})")
g, m, msg, c = run("pyramid", ["0,0,0", "0,2,0", "3"])
vs = [p for _i, p in bridge.subobject_parts(g)["vertices"]] if g is not None else []
check(any(math.dist(p, (0, 2, 0)) < 1e-9 for p in vs),
      "Pyramid (inscribed): a CORNER lands on the picked point (0, 2)")
g, m, msg, c = run("pyramid", ["Circumscribed", "NumSides=4", "0,0,0", "0,2,0", "3"])
lo_hi = bb(m) if m is not None else None
check(m is not None and rel(ob.volume(m), 16 * 3 / 3) < 1e-12
      and lo_hi[:2] == (-2.0, -2.0) and lo_hi[3:5] == (2.0, 2.0),
      f"Pyramid (circumscribed): a SIDE MIDPOINT lands on the pick -- an axis-aligned 4 x 4 "
      f"base, volume 16 ({lo_hi})")

print("\n-- in the FRONT CPlane, the command builds there --")
g, m, msg, c = run("truncatedcone", ["0,0,0", "3", "4", "1"], plane=FRONT)
check(m is not None and bb(m) == (-3.0, -4.0, -3.0, 3.0, 0.0, 3.0),
      f"the height runs along Front's normal (-Y) ({m is not None and bb(m)})")

print("\n-- options that are not built say so, and build nothing --")
for key, lines, words in (("truncatedcone", ["Vertical"], "not implemented"),
                          ("torus", ["FixInnerDimension"], "not implemented"),
                          ("tube", ["WallThickness"], "not implemented"),
                          ("ellipsoid", ["FromFoci"], "not implemented"),
                          ("pyramid", ["NumSides=2"], ">= 3"),
                          ("truncatedpyramid", ["NumSides=2"], ">= 3"),
                          ("truncatedpyramid", ["DirectionConstraint"], "not implemented"),
                          ("truncatedpyramid", ["Vertical"], "not implemented"),
                          ("truncatedpyramid", ["AroundCurve"], "not implemented"),
                          ("tube", ["0,0,0", "2", "2", "3"], "same radius")):
    g, m, msg, c = run(key, lines)
    check(words in (msg or "") and g is None, f"{key} {lines[-1]}: {msg!r}")

print("\n-- save + reload: every one rebuilds from its recipe --")
made = [bridge.make_torus(C, 5.0, 1.5, FRONT), bridge.make_ellipsoid(C, 3.0, 2.0, 1.0, FRONT),
        bridge.make_truncated_cone(C, 3.0, 1.0, 4.0), bridge.make_tube(C, 1.0, 3.0, 4.0),
        bridge.make_pyramid(C, 2.0, 5, 3.0, True, FRONT),
        bridge.make_pyramid(C, 2.0, 5, 3.0, True, FRONT, solid=False),
        bridge.make_truncated_cone(C, 3.0, 1.0, 4.0, FRONT, solid=False),
        bridge.make_truncated_pyramid(C, math.sqrt(2.0), math.sqrt(2.0) / 2.0, 4, 3.0, True,
                                      FRONT),
        bridge.make_truncated_pyramid(C, math.sqrt(2.0), math.sqrt(2.0) / 2.0, 4, 3.0, True,
                                      FRONT, solid=False)]
want = [(ob.face_types(kernel.master_of(g)), round(area(kernel.master_of(g)), 7))
        for g in made]
f3 = r3.File3dm()
for g in made:
    f3.Objects.Add(g, None)
path = os.path.join(tempfile.mkdtemp(prefix="g106_"), "g106.3dm")
f3.Write(path, 8)
kernel.forget_masters()
back = [o.Geometry for o in r3.File3dm.Read(path).Objects]
restored, lost = bridge.rehydrate_document(back)
got = [(ob.face_types(kernel.master_of(g)), round(area(kernel.master_of(g)), 7))
       if kernel.master_of(g) is not None else None for g in back]
check(restored == 9 and lost == 0 and got == want, f"all nine rebuild ({restored}/{lost})")
check(not ob.is_airtight(kernel.master_of(back[5])),
      "the reloaded Solid=No pyramid is still open")
check(open_truncated_cone_problem(back[6], 3.0, 1.0, 4.0) is None,
      "the reloaded Solid=No truncated cone is still one open conical face")
check(rel(ob.volume(kernel.master_of(back[7])), 7.0) < 1e-9,
      "the reloaded TruncatedPyramid keeps its exact volume 7")
check(ob.face_types(kernel.master_of(back[8])) == {"PLANE": 4}
      and not ob.is_airtight(kernel.master_of(back[8])),
      "the reloaded Solid=No truncated pyramid is still 4 open planes")
cut = bridge.boolean_occt(back[0], bridge.make_box((-10, -10, 0), (10, 10, 0), 20),
                          "INTERSECT")
check(cut is not None and kernel.master_of(cut) is not None,
      f"a reloaded torus still booleans analytically ({bridge.last_occt_decline()})")
_tp_union = bridge.boolean_occt(
    bridge.make_truncated_pyramid((0.0, 0.0, 0.0), math.sqrt(2.0), math.sqrt(2.0) / 2.0,
                                  4, 3.0, True),
    bridge.make_box((0.0, -0.5, 0.0), (2.0, 0.5, 0.0), 1.0),
    "UNION")
_m_union = kernel.master_of(_tp_union) if _tp_union is not None else None
check(_m_union is not None and ob.is_airtight(_m_union)
      and set(ob.face_types(_m_union)) == {"PLANE"},
      f"TruncatedPyramid BooleanUnion with Box stays all-PLANE and airtight "
      f"({_m_union is not None and ob.face_types(_m_union)})")

print("\n-- the open truncated cone is one Undo step --")
bridge.refresh_display_objects = lambda ctx, changes: True      # no display to refresh
class HeadlessContext(commands.NarwhalContext):
    """The real context with the real Undo capture and model insertion; only the Blender
    display object is left out (there is no display in this headless suite)."""

    def _add_geometry(self, geom, base_name, layer_index, publication=None, attributes=None):
        self.note_change(base_name)
        name = self.next_name(base_name)
        self.model.add_object(geom, name, layer_index, attributes=attributes)
        return name, name


real = HeadlessContext(model.NarwhalModel())
real.selected_objects = lambda: []
real.rebuild_display = lambda: None
real.select_by_names = lambda names: None
cmd = type(commands.COMMANDS["truncatedcone"])()
cmd.begin(real)
for line in ("Solid=No", "0,0,0", "3", "4", "1"):
    cmd.feed(line, real)
objects = lambda: [o.Geometry for o in real.model.file.Objects]
check(len(objects()) == 1 and open_truncated_cone_problem(objects()[0], 3.0, 1.0, 4.0) is None,
      "the command adds exactly one open truncated cone")
real.undo_last()
check(len(objects()) == 0, "one Undo removes it")
real.redo_last()
check(len(objects()) == 1 and open_truncated_cone_problem(objects()[0], 3.0, 1.0, 4.0) is None,
      "one Redo brings back the same open truncated cone")

print("\n-- TruncatedPyramid is one Undo step --")
real_tp = HeadlessContext(model.NarwhalModel())
real_tp.selected_objects = lambda: []
real_tp.rebuild_display = lambda: None
real_tp.select_by_names = lambda names: None
cmd_tp = type(commands.COMMANDS["truncatedpyramid"])()
cmd_tp.begin(real_tp)
for line in ("NumSides=4", "0,0,0", str(math.sqrt(2.0)), "", "3", str(math.sqrt(2.0) / 2.0)):
    cmd_tp.feed(line, real_tp)
tp_objects = lambda: [o.Geometry for o in real_tp.model.file.Objects]
check(len(tp_objects()) == 1 and rel(ob.volume(kernel.master_of(tp_objects()[0])), 7.0) < 1e-9,
      "TruncatedPyramid adds exactly one frustum (volume 7)")
real_tp.undo_last()
check(len(tp_objects()) == 0, "TruncatedPyramid: one Undo removes it")
real_tp.redo_last()
check(len(tp_objects()) == 1 and rel(ob.volume(kernel.master_of(tp_objects()[0])), 7.0) < 1e-9,
      "TruncatedPyramid: one Redo brings back the same frustum")

print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    for f_ in failures:
        print("FAIL:", f_)
    sys.exit(1)
print("EXACT PRIMITIVES PASSED")
