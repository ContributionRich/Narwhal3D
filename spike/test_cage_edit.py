"""CageEdit: captives follow a control cage exactly, through the Rust volume.

MEASURED before: CageEdit did not exist. These checks drive the real command, edit the
cage's points the way the control-point tools do, and compare every captive with the
closed form of a trilinear (degree 1) or reproduced-linear (degree 3) cage. A captive
NURBS must keep its degree, knot count and weights -- a cage moves control points,
never samples the curve.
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


_load("narwhal3d.cplane", "narwhal3d/cplane.py")
bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
undo = _load("narwhal3d.undo", "narwhal3d/undo.py")
model = _load("narwhal3d.model", "narwhal3d/model.py")
_load("narwhal3d.options", "narwhal3d/options.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")
native_surface = _load("narwhal3d.native_surface", "narwhal3d/native_surface.py")
native_cage = _load("narwhal3d.native_cage", "narwhal3d/native_cage.py")
cage = _load("narwhal3d.cage", "narwhal3d/cage.py")
_load("narwhal3d.surface_commands", "narwhal3d/surface_commands.py")

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


if not native_cage.available():
    print("  skip  CageEdit needs the Rust pure core (set NARWHAL_PURE_CORE)")
    sys.exit(0)


class Ctx:
    def __init__(self, named=()):
        self.model = model.NarwhalModel()
        self.undo = undo.UndoStack()
        self.added = []
        for nm, g in named:
            self.model.add_object(g, nm, 0)

    def begin_undo(self, name):
        return self.undo.begin(name)

    def end_undo(self):
        return self.undo.end()

    def abandon_undo(self):
        return self.undo.abandon()

    def note_change(self, label=None):
        if not self.undo.enabled:
            return False
        if self.undo.recording and self.undo.captured:
            return False
        implicit = not self.undo.recording
        if implicit:
            self.undo.begin(label or "Change")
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

    def add_geometry(self, geom, base_name, layer_index=None):
        self.note_change(base_name)
        nm = f"{base_name}_{len(self.added) + 1}"
        self.model.add_object(geom, nm, 0)
        self.added.append(nm)
        return nm, nm

    def geom_by_name(self, name):
        for o in self.model.file.Objects:
            if o.Attributes.Name == name:
                return o.Geometry
        return None

    def object_by_name(self, name):
        return None

    def selected_objects(self):
        return [types.SimpleNamespace(name=n) for n in self.selection]

    def active_cplane(self):
        return None


def run(named, select, opts_=()):
    ctx = Ctx(named)
    ctx.selection = list(select)
    cls = type(commands.COMMANDS["cageedit"])
    cls.reset_sticky()
    c = cls()
    for k, v in opts_:
        c.opt[k] = v
    msg, done = c.begin(ctx)
    # MEASURED order: control object, coordinate system, cage parameters, region --
    # each accepted with Enter.
    for _ in range(4):
        if done:
            break
        msg, done = c.feed("", ctx)
    return ctx, msg


def edit_cage(ctx, cage_name, moves):
    """Move cage lattice points {lattice index: (dx, dy, dz)} like the grip tools do."""
    geom = ctx.geom_by_name(cage_name)
    binding = cage.binding_of(geom)
    order = cage.serpentine(binding["counts"])
    for lattice_index, (dx, dy, dz) in moves.items():
        vertex = order.index(lattice_index)
        x, y, z = bridge.control_point_at(geom, vertex)
        assert bridge.set_control_point(geom, vertex, (x + dx, y + dy, z + dz))
    return cage.refresh(ctx.model, geom)


def euclid(curve):
    out = []
    for i in range(len(curve.Points)):
        p = curve.Points[i]
        out.append((p.X / p.W, p.Y / p.W, p.Z / p.W, p.W))
    return out


print("\n-- the command builds a bounding-box cage --")
circle = bridge.make_circle((5, 3, 2), 4.0)            # box x 1..9, y -1..7, z = 2 (flat)
lifted = bridge.make_circle((5, 3, 6), 4.0)            # gives the cage height 2..6
ctx, msg = run([("ring", circle), ("top", lifted)], ["ring", "top"],
               [("XPointCount", 2), ("YPointCount", 2), ("ZPointCount", 2),
                ("XDegree", 1), ("YDegree", 1), ("ZDegree", 1)])
check(ctx.added == ["Cage_1"] and "2 x 2 x 2" in (msg or ""), f"a 2x2x2 cage is created ({msg!r})")
binding = cage.binding_of(ctx.geom_by_name("Cage_1")) if ctx.added else None
check(binding is not None and binding["origin"] == [1.0, -1.0, 2.0]
      and binding["axes"] == [[8.0, 0.0, 0.0], [0.0, 8.0, 0.0], [0.0, 0.0, 4.0]],
      f"the cage is the captives' exact bounding box ({binding and binding['origin']})")

print("\n-- the measured prompt order, every stage accepting Enter --")
cls = type(commands.COMMANDS["cageedit"])
cls.reset_sticky()
pctx = Ctx([("ring", circle), ("top", lifted)])
pctx.selection = ["ring", "top"]
c = cls()
c.begin(pctx)
seen = [c.prompt]
for _ in range(3):
    c.feed("", pctx)
    seen.append(c.prompt)
check(seen == ["Select control object ( BoundingBox  Line  Rectangle  Box ):",
               "Coordinate system <World> ( CPlane  World ):",
               "Cage parameters ( XPointCount=4  YPointCount=4  ZPointCount=4  "
               "XDegree=3  YDegree=3  ZDegree=3 ):",
               "Region to edit <Global> ( Global ):"],
      f"control object -> coordinate system -> cage parameters -> region ({seen})")
msg, done = c.feed("Banana", pctx)
check(not done and "choose one of" in msg, f"unknown input re-prompts ({msg!r})")
c.feed("", pctx)
check(pctx.added == ["Cage_1"], "Enter at the region prompt creates the cage")

print("\n-- CPlane coordinate system and sticky cage parameters --")
rot = types.SimpleNamespace(origin=(0.0, 0.0, 0.0), xaxis=(0.0, 1.0, 0.0),
                            yaxis=(-1.0, 0.0, 0.0), zaxis=(0.0, 0.0, 1.0))
cls.reset_sticky()
pctx = Ctx([("ring", circle), ("top", lifted)])
pctx.selection = ["ring", "top"]
pctx.active_cplane = lambda: rot
c = cls()
c.begin(pctx)
for token in ("", "CPlane", "XPointCount=2", "XDegree=1", "", ""):
    msg, done = c.feed(token, pctx)
check(done and pctx.added == ["Cage_1"], f"a CPlane-aligned bounding cage is created ({msg!r})")
b = cage.binding_of(pctx.geom_by_name("Cage_1")) if pctx.added else None
check(b is not None and b["axes"][0] == [0.0, 8.0, 0.0] and b["axes"][1] == [-8.0, 0.0, 0.0]
      and b["counts"] == [2, 4, 4] and b["degrees"] == [1, 3, 3],
      f"the cage follows the CPlane axes with the typed X parameters ({b and b['axes']})")
c2 = cls()
c2.begin(pctx)
c2.feed("", pctx)
check(c2.prompt.startswith("Coordinate system <CPlane>") and c2.opt["XPointCount"] == 2
      and c2.opt["XDegree"] == 1,
      f"the coordinate system and cage parameters are sticky ({c2.prompt!r})")
cls.reset_sticky()

print("\n-- an unmoved cage changes nothing --")
before = euclid(ctx.geom_by_name("ring"))
edit_cage(ctx, "Cage_1", {})
after = euclid(ctx.geom_by_name("ring"))
check(all(max(abs(a - b) for a, b in zip(p, q)) < 1e-12 for p, q in zip(before, after)),
      "refreshing an untouched cage leaves the captive exactly in place")

print("\n-- moving one corner deforms trilinearly --")
# Lattice index 7 is corner (1,1,1) = (9, 7, 6). Trilinear: a control point at local
# (u, v, w) rises by 3 * u * v * w. The ring is at w = 0, so it must not move at all;
# the top ring (w = 1) rises by 3uv.
n = edit_cage(ctx, "Cage_1", {7: (0.0, 0.0, 3.0)})
ring, top = ctx.geom_by_name("ring"), ctx.geom_by_name("top")
check(n == 2, f"both captives were rebuilt ({n})")
ring_ok = all(abs(p[2] - 2.0) < 1e-12 for p in euclid(ring))
top_ok = True
for (x, y, z, w), (x0, y0, z0, w0) in zip(euclid(top), euclid(lifted)):
    u, v = (x0 - 1.0) / 8.0, (y0 + 1.0) / 8.0
    top_ok &= abs(z - (6.0 + 3.0 * u * v)) < 1e-12 and abs(w - w0) < 1e-15
check(ring_ok, "the bottom ring (w = 0) is untouched")
check(top_ok, "every top-ring control point rises by exactly 3uv, weights unchanged")
check(isinstance(top, r3.NurbsCurve) and top.Degree == 2 and len(top.Points) == 9
      and top.IsRational and top.IsClosed,
      "the deformed circle is still an exact closed rational degree-2 NURBS with 9 points")

from narwhal3d import kernel as _kernel  # noqa: E402
check(top.GetUserString(cage.CAGE_DEFORM_KEY) == cage.CAGE_DEFORM_VALUE
      and "approx" in _kernel.describe(top),
      f"a cage-deformed captive is described as approx ({_kernel.describe(top)!r})")
check("approx" not in _kernel.describe(lifted), "an undeformed curve is not described as approx")

print("\n-- edits never accumulate: moving the corner back restores the captive --")
edit_cage(ctx, "Cage_1", {7: (0.0, 0.0, -3.0)})
restored = euclid(ctx.geom_by_name("top"))
check(all(max(abs(a - b) for a, b in zip(p, q)) < 1e-12
          for p, q in zip(restored, euclid(lifted))),
      "the captive is rebuilt from its rest copy, back to the original exactly")

print("\n-- a degree-3 cage moved rigidly translates its captives --")
srf = bridge.make_srf_pt([(0, 0, 0), (10, 0, 0), (10, 6, 3), (0, 6, 0)])
pt = r3.Point(r3.Point3d(5, 3, 1))
ctx, msg = run([("patch", srf), ("dot", pt)], ["patch", "dot"])
check(ctx.added and "4 x 4 x 4" in (msg or ""), f"the default cage is 4 x 4 x 4 ({msg!r})")
total = 64
edit_cage(ctx, "Cage_1", {i: (1.0, -2.0, 0.5) for i in range(total)})
moved = ctx.geom_by_name("patch")
face = moved.Faces[0].UnderlyingSurface().ToNurbsSurface() if isinstance(moved, r3.Brep) else None
corner = face.Points[1, 1] if face is not None else None
check(corner is not None and abs(corner.X - 11.0) < 1e-9 and abs(corner.Y - 4.0) < 1e-9
      and abs(corner.Z - 3.5) < 1e-9 and moved.IsSurface,
      "the surface's control points translate exactly and it stays one untrimmed surface")
dot = ctx.geom_by_name("dot")
check(isinstance(dot, r3.Point) and abs(dot.Location.X - 6.0) < 1e-9
      and abs(dot.Location.Y - 1.0) < 1e-9 and abs(dot.Location.Z - 1.5) < 1e-9,
      "a point captive translates exactly")

print("\n-- a degree-3 cage bends with the cubic basis --")
# 4 points, degree 3 = one Bezier span per direction. Lattice point (1,1,1) has basis
# 3t(1-t)^2 in each direction; at the box centre t = 0.5 that is 0.375, so lifting it
# by 2 lifts the centre by 2 * 0.375^3. A linear (or wrong-degree) volume gives another
# number; a rigid move cannot tell them apart, which is why this check exists.
corners = [r3.Point(r3.Point3d(0, 0, 0)), r3.Point(r3.Point3d(8, 8, 8))]
centre = r3.Point(r3.Point3d(4, 4, 4))
ctx, msg = run([("a", corners[0]), ("b", corners[1]), ("c", centre)], ["a", "b", "c"])
edit_cage(ctx, "Cage_1", {1 + 4 * (1 + 4 * 1): (0.0, 0.0, 2.0)})
lifted_centre = ctx.geom_by_name("c").Location.Z
check(abs(lifted_centre - (4.0 + 2.0 * 0.375 ** 3)) < 1e-12,
      f"the centre rises by 2 x 0.375^3 = {2 * 0.375 ** 3:.9f} ({lifted_centre - 4.0:.9f})")
check(ctx.geom_by_name("a").Location.Z == 0.0, "a corner the moved point does not reach stays put")

print("\n-- an affine cage move is detected in Rust and applied exactly --")
# Scale the whole 4x4x4 lattice X x1.5 about x=0: the Rust fit must find that matrix, the
# rigid circle becomes the exact ellipse (weights kept) and the captive is NOT approx.
ring_only = bridge.make_circle((5, 3, 2), 4.0)
ctx, msg = run([("ring", ring_only), ("top", lifted)], ["ring", "top"])
cage_geom = ctx.geom_by_name("Cage_1")
lattice_now = [bridge.control_point_at(cage_geom, v) for v in range(64)]
edit_cage(ctx, "Cage_1", {cage.serpentine([4, 4, 4])[v]: (0.5 * lattice_now[v][0], 0.0, 0.0)
                          for v in range(64)})
ell = ctx.geom_by_name("ring")
ell_ok = all(abs(x - 1.5 * x0) < 1e-12 and abs(y - y0) < 1e-12 and abs(w - w0) < 1e-15
             for (x, y, _z, w), (x0, y0, _z0, w0) in zip(euclid(ell), euclid(ring_only)))
check(ell_ok, "an affine cage move maps the circle to the exact ellipse, weights kept")
check(ell.GetUserString(cage.CAGE_DEFORM_KEY) == cage.CAGE_AFFINE_VALUE
      and "approx" not in _kernel.describe(ell),
      f"an affine cage move is labelled exact, not approx ({_kernel.describe(ell)!r})")
edit_cage(ctx, "Cage_1", {5: (0.0, 0.0, 0.25)})
check(ctx.geom_by_name("ring").GetUserString(cage.CAGE_DEFORM_KEY) == cage.CAGE_DEFORM_VALUE,
      "one more moved cage point makes it non-affine again: labelled approx")

print("\n-- polysurfaces and solids: exact under an affine move --")
occt = bridge._occt()


def shape_of(geom):
    return _kernel.master_of(geom) or bridge._occt_operand(geom)


def scale_x(ctx, name, factor):
    g = ctx.geom_by_name(name)
    order = cage.serpentine(cage.binding_of(g)["counts"])
    pts = [bridge.control_point_at(g, v) for v in range(len(order))]
    return edit_cage(ctx, name, {order[v]: ((factor - 1.0) * pts[v][0], 0.0, 0.0)
                                 for v in range(len(order))})


box = bridge.make_box((0, 0, 0), (10, 10, 0), 10)
ctx, msg = run([("box", box)], ["box"])
check(ctx.added == ["Cage_1"], f"a solid is accepted as a captive ({msg!r})")
scale_x(ctx, "Cage_1", 1.5)
sbox = ctx.geom_by_name("box")
shape = shape_of(sbox)
check(shape is not None and occt.is_airtight(shape)
      and abs(occt.volume(shape) - 1500.0) < 1e-9
      and occt.face_types(shape) == {"PLANE": 6},
      f"box under cage X x1.5: airtight, volume 1500 exactly, 6 analytic planes "
      f"({shape is not None and occt.face_types(shape)})")
check(sbox.GetUserString(cage.CAGE_DEFORM_KEY) == cage.CAGE_AFFINE_VALUE
      and "approx" not in _kernel.describe(sbox) and _kernel.honesty_problem(sbox) is None,
      f"the affine solid is labelled exact and honest ({_kernel.describe(sbox)!r})")

cyl = bridge.make_cylinder((0, 0, 0), 2.0, 5.0)
ctx, msg = run([("cyl", cyl)], ["cyl"])
scale_x(ctx, "Cage_1", 1.5)
scyl = shape_of(ctx.geom_by_name("cyl"))
check(scyl is not None and occt.is_airtight(scyl)
      and abs(occt.volume(scyl) - math.pi * 2.0 * 3.0 * 5.0) < 1e-6,
      f"cylinder r2 h5 under cage X x1.5 is the exact elliptic cylinder, volume pi*2*3*5 "
      f"({scyl is not None and occt.volume(scyl)})")

print("\n-- polysurfaces and solids: a non-affine move maps exact NURBS poles (approx) --")
ctx, msg = run([("box", box)], ["box"])
edit_cage(ctx, "Cage_1", {63: (2.0, 2.0, 3.0)})
bent = ctx.geom_by_name("box")
bshape = shape_of(bent)
check(bshape is not None and occt.is_airtight(bshape) and occt.face_count(bshape) == 6
      and occt.face_types(bshape) == {"BSPLINE": 6},
      f"box with a moved cage corner: airtight, still 6 faces, each a NURBS surface "
      f"({bshape is not None and occt.face_types(bshape)})")
from OCP.BRep import BRep_Tool  # noqa: E402
corners = sorted(tuple(round(c, 9) for c in (lambda q: (q.X(), q.Y(), q.Z()))(BRep_Tool.Pnt_s(v)))
                 for v in occt._unique_vertices(bshape)) if bshape is not None else []
check((12.0, 12.0, 13.0) in corners and (0.0, 0.0, 0.0) in corners and len(corners) == 8,
      f"the moved cage corner carries the box corner to exactly (12, 12, 13) ({corners[-1:]})")
vol = occt.volume(bshape) if bshape is not None else 0.0
check(1000.0 + 1e-3 < vol < 12.0 * 12.0 * 13.0,
      f"pulling the far corner out grows the volume, bounded by the hull of the moved poles ({vol})")
check(bent.GetUserString(cage.CAGE_DEFORM_KEY) == cage.CAGE_DEFORM_VALUE
      and "approx" in _kernel.describe(bent) and _kernel.honesty_problem(bent) is None,
      f"the non-affine solid is labelled approx and passes honesty ({_kernel.describe(bent)!r})")
ctx, msg = run([("cyl", cyl)], ["cyl"])
edit_cage(ctx, "Cage_1", {21: (0.0, 0.0, 1.5)})
ccyl = shape_of(ctx.geom_by_name("cyl"))
check(ccyl is not None and occt.is_airtight(ccyl) and occt.face_count(ccyl) == 3,
      "cylinder with a moved inner cage point: airtight, still 3 faces (never faceted)")
edit_cage(ctx, "Cage_1", {21: (0.0, 0.0, -1.5)})
back = shape_of(ctx.geom_by_name("cyl"))
check(back is not None and abs(occt.volume(back) - math.pi * 4.0 * 5.0) < 1e-6
      and ctx.geom_by_name("cyl").GetUserString(cage.CAGE_DEFORM_KEY) == cage.CAGE_AFFINE_VALUE,
      "moving the point back is the identity (affine): the exact cylinder returns")

holed = bridge.make_planar_srf([r3.PolylineCurve([r3.Point3d(*p) for p in
                                                  ((0, 0, 0), (4, 0, 0), (4, 4, 0), (0, 4, 0), (0, 0, 0))]),
                                bridge.make_circle((2, 2, 0), 1.0)])[0]
ctx, msg = run([("holed", holed)], ["holed"], [("ZPointCount", 2)])
check(ctx.added == ["Cage_1"], f"a trimmed (holed) surface is accepted ({msg!r})")
edit_cage(ctx, "Cage_1", {5: (0.0, 0.0, 1.0)})
hshape = shape_of(ctx.geom_by_name("holed"))
check(hshape is not None and occt.is_valid(hshape) and occt.face_count(hshape) == 1
      and len(occt._unique_edges(hshape)) == len(occt._unique_edges(shape_of(holed))),
      "the holed surface deforms as one valid face and keeps its hole's trim")
print("\n-- honest refusals --")
ctx, msg = run([("ring", circle)], ["ring"], [("XPointCount", 1)])
check(not ctx.added and "at least 2" in (msg or ""), f"PointCount=1 is refused ({msg!r})")

print("\n-- Line, Rectangle, and Box controllers deform exact NURBS captives --")
def run_controller(named, select, mode, feeds, opts_=()):
    ctx = Ctx(named)
    ctx.selection = []
    cls = type(commands.COMMANDS["cageedit"])
    cls.reset_sticky()
    c = cls()
    for k, v in opts_:
        c.opt[k] = v
    c.begin(ctx)
    msg, done = c.feed(mode, ctx)
    check(not done and c.active_modes() == {mode}, f"{mode} mode activates ({msg!r})")
    ctx.selection = list(select)
    c.feed("", ctx)
    for token in feeds:
        msg, done = c.feed(token, ctx)
    check(not done and c.prompt.startswith("Cage parameters"),
          f"{mode} controller asks for the cage parameters after its picks ({c.prompt!r})")
    msg, done = c.feed("", ctx)
    check(done, f"{mode} controller completes ({msg!r})")
    return ctx, msg

lin_opts = [("XPointCount", 2), ("YPointCount", 2), ("ZPointCount", 2),
            ("XDegree", 1), ("YDegree", 1), ("ZDegree", 1)]
# Line controller around planar circle: true 1D 2x1x1 cage; lifting q[1] by +2 lifts each CV by 2u.
ctx, msg = run_controller([("ring", circle)], ["ring"], "Line", ["1,3,2", "9,3,2"], lin_opts)
check(ctx.added == ["Cage_1"] and "2 x 1 x 1" in (msg or ""),
      f"Line controller creates true 1D 2x1x1 cage ({msg!r})")
knots_before = [circle.Knots[i] for i in range(len(circle.Knots))]
edit_cage(ctx, "Cage_1", {1: (0.0, 0.0, 2.0)})
moved_line = ctx.geom_by_name("ring")
line_coords_ok = all(
    abs(x - x0) < 1e-12 and abs(y - y0) < 1e-12
    and abs(z - (2.0 + 2.0 * (x0 - 1.0) / 8.0)) < 1e-12 and abs(w - w0) < 1e-15
    for (x, y, z, w), (x0, y0, z0, w0) in zip(euclid(moved_line), euclid(circle))
)
check(line_coords_ok, "Line controller lifts every circle CV by exact closed-form 2u")
check(isinstance(moved_line, r3.NurbsCurve) and moved_line.Degree == circle.Degree
      and [moved_line.Knots[i] for i in range(len(moved_line.Knots))] == knots_before
      and moved_line.IsRational and moved_line.IsClosed,
      "Line controller preserves exact NURBS degree, knot vector, and rationality")

# Line controller around a genuinely 3D NURBS curve (nonzero extent in BOTH Y and Z):
# true 1D 2x1x1 cage (only 2 points), exact rest identity, closed-form displacement, one Undo/Redo.
curve3d = r3.NurbsCurve.CreateControlPointCurve(
    [r3.Point3d(1.0, -1.0, -2.5), r3.Point3d(3.0, 5.0, 4.0),
     r3.Point3d(6.0, -2.0, 3.5), r3.Point3d(9.0, 4.0, -3.0)],
    3,
)
knots3d = [curve3d.Knots[i] for i in range(len(curve3d.Knots))]
ctx, msg = run_controller([("crv3d", curve3d)], ["crv3d"], "Line", ["1,0,0", "9,0,0"], lin_opts)
line3d_binding = cage.binding_of(ctx.geom_by_name("Cage_1"))
check(line3d_binding is not None and line3d_binding["counts"] == [2, 1, 1]
      and line3d_binding["degrees"] == [1, 0, 0]
      and len(bridge.control_points(ctx.geom_by_name("Cage_1"))) == 2,
      "Line controller around 3D curve builds a true 1D 2-point cage")
check(len(ctx.undo.undo_names()) == 1 and ctx.undo_last() is not None
      and ctx.geom_by_name("Cage_1") is None
      and ctx.redo_last() is not None and ctx.geom_by_name("Cage_1") is not None,
      "Line cage creation is one Undo step and Redo restores it")
edit_cage(ctx, "Cage_1", {})
check(all(max(abs(a - b) for a, b in zip(p, q)) < 1e-13
          for p, q in zip(euclid(ctx.geom_by_name("crv3d")), euclid(curve3d))),
      "Line controller rest identity is exact for 3D captive")
edit_cage(ctx, "Cage_1", {1: (0.0, 2.0, 4.0)})
moved_line3d = ctx.geom_by_name("crv3d")
line3d_ok = all(
    abs(x - x0) < 1e-12
    and abs(y - (y0 + 2.0 * (x0 - 1.0) / 8.0)) < 1e-12
    and abs(z - (z0 + 4.0 * (x0 - 1.0) / 8.0)) < 1e-12
    for (x, y, z, _w), (x0, y0, z0, _w0) in zip(euclid(moved_line3d), euclid(curve3d))
)
check(line3d_ok and moved_line3d.Degree == curve3d.Degree
      and [moved_line3d.Knots[i] for i in range(len(moved_line3d.Knots))] == knots3d,
      "Line controller deforms 3D curve preserving exact perpendicular Y/Z offsets and knots")

# Save/reload round-trip for the 1D Line cage with [0, 0, 0] perpendicular axes and 3D captive.
with tempfile.TemporaryDirectory() as tmpdir:
    save_path = os.path.join(tmpdir, "line_1d_cage.3dm")
    check(ctx.model.save(save_path), "1D Line cage model saves to .3dm")
    reloaded_ctx = Ctx()
    reloaded_ctx.model = model.NarwhalModel.load(save_path)
    reloaded_binding = cage.binding_of(reloaded_ctx.geom_by_name("Cage_1"))
    check(reloaded_binding is not None
          and reloaded_binding["axes"][1] == [0.0, 0.0, 0.0]
          and reloaded_binding["axes"][2] == [0.0, 0.0, 0.0]
          and reloaded_binding["counts"] == [2, 1, 1]
          and reloaded_binding["degrees"] == [1, 0, 0],
          "reloaded 1D Line cage preserves [0,0,0] perpendicular axes and 2x1x1 shape")
    # Cage_1 was saved with q[1] offset by (0, +2, +4); move by (0, +1, -2) -> net (0, +3, +2).
    reloaded_n = edit_cage(reloaded_ctx, "Cage_1", {1: (0.0, 1.0, -2.0)})
    reloaded_line3d = reloaded_ctx.geom_by_name("crv3d")
    reloaded_line3d_ok = all(
        abs(x - x0) < 1e-12
        and abs(y - (y0 + 3.0 * (x0 - 1.0) / 8.0)) < 1e-12
        and abs(z - (z0 + 2.0 * (x0 - 1.0) / 8.0)) < 1e-12
        for (x, y, z, _w), (x0, y0, z0, _w0) in zip(euclid(reloaded_line3d), euclid(curve3d))
    )
    check(reloaded_n == 1 and reloaded_line3d_ok
          and reloaded_line3d.Degree == curve3d.Degree
          and [reloaded_line3d.Knots[i] for i in range(len(reloaded_line3d.Knots))] == knots3d,
          "reloaded 1D Line cage still deforms 3D captive off the line accurately")

# Rectangle controller around a genuinely 3D NURBS curve: true 2D 2x2x1 cage (4 points),
# exact rest identity, closed-form displacement preserving Z offsets, one Undo/Redo.
ctx, msg = run_controller([("crv3d", curve3d)], ["crv3d"], "Rectangle", ["1,-3,0", "9,5,0"], lin_opts)
rect3d_binding = cage.binding_of(ctx.geom_by_name("Cage_1"))
check(rect3d_binding is not None and rect3d_binding["counts"] == [2, 2, 1]
      and rect3d_binding["degrees"] == [1, 1, 0]
      and len(bridge.control_points(ctx.geom_by_name("Cage_1"))) == 4,
      f"Rectangle controller around 3D curve builds a true 2D 2x2x1 cage ({msg!r})")
check(len(ctx.undo.undo_names()) == 1 and ctx.undo_last() is not None
      and ctx.geom_by_name("Cage_1") is None
      and ctx.redo_last() is not None and ctx.geom_by_name("Cage_1") is not None,
      "Rectangle cage creation is one Undo step and Redo restores it")
edit_cage(ctx, "Cage_1", {})
check(all(max(abs(a - b) for a, b in zip(p, q)) < 1e-13
          for p, q in zip(euclid(ctx.geom_by_name("crv3d")), euclid(curve3d))),
      "Rectangle controller rest identity is exact for 3D captive")
edit_cage(ctx, "Cage_1", {1: (0.0, 0.0, 8.0)})
moved_rect3d = ctx.geom_by_name("crv3d")
rect3d_ok = all(
    abs(x - x0) < 1e-12 and abs(y - y0) < 1e-12
    and abs(z - (z0 + 8.0 * ((x0 - 1.0) / 8.0) * (1.0 - (y0 + 3.0) / 8.0))) < 1e-12
    for (x, y, z, _w), (x0, y0, z0, _w0) in zip(euclid(moved_rect3d), euclid(curve3d))
)
check(rect3d_ok and moved_rect3d.Degree == curve3d.Degree
      and [moved_rect3d.Knots[i] for i in range(len(moved_rect3d.Knots))] == knots3d,
      "Rectangle controller deforms 3D curve preserving exact Z offsets and knots")

# Box controller around 3D pair of rings: lifting (1,1,1) by +3 leaves w=0 fixed, lifts w=1 by 3uv.
ctx, msg = run_controller([("ring", circle), ("top", lifted)], ["ring", "top"],
                          "Box", ["1,-1,2", "9,7,2", "4"], lin_opts)
check(ctx.added == ["Cage_1"] and "2 x 2 x 2" in (msg or "")
      and "outside the box" in (msg or "").lower(),
      f"Box controller creates 2x2x2 cage and notes inside-only rule ({msg!r})")
check(len(ctx.undo.undo_names()) == 1 and ctx.undo_last() is not None
      and ctx.geom_by_name("Cage_1") is None
      and ctx.redo_last() is not None and ctx.geom_by_name("Cage_1") is not None,
      "Box cage creation is one Undo step and Redo restores it")
edit_cage(ctx, "Cage_1", {7: (0.0, 0.0, 3.0)})
moved_box_bottom = ctx.geom_by_name("ring")
moved_box = ctx.geom_by_name("top")
box_bottom_ok = all(abs(z - 2.0) < 1e-12 for _x, _y, z, _w in euclid(moved_box_bottom))
box_top_ok = all(
    abs(x - x0) < 1e-12 and abs(y - y0) < 1e-12
    and abs(z - (6.0 + 3.0 * ((x0 - 1.0) / 8.0) * ((y0 + 1.0) / 8.0))) < 1e-12
    and abs(w - w0) < 1e-15
    for (x, y, z, w), (x0, y0, z0, w0) in zip(euclid(moved_box), euclid(lifted))
)
check(box_bottom_ok and box_top_ok,
      "Box controller leaves w=0 untouched and lifts w=1 by exact closed-form 3uv")
check(isinstance(moved_box, r3.NurbsCurve) and moved_box.Degree == lifted.Degree
      and len(moved_box.Points) == 9 and moved_box.IsRational and moved_box.IsClosed,
      "Box controller preserves exact NURBS structure")

# A translated Box cage that holds only PART of a captive is not an affine move of that
# captive: points outside stay put, so it must take (and be labelled) the approx route.
ctx, msg = run_controller([("crv3d", curve3d)], ["crv3d"], "Box", ["0,-3,-3", "5,5,-3", "8"], lin_opts)
edit_cage(ctx, "Cage_1", {i: (0.0, 0.0, 1.0) for i in range(8)})
part = ctx.geom_by_name("crv3d")
check(part.GetUserString(cage.CAGE_DEFORM_KEY) == cage.CAGE_DEFORM_VALUE
      and abs(euclid(part)[-1][2] - euclid(curve3d)[-1][2]) < 1e-15
      and abs(euclid(part)[0][2] - (euclid(curve3d)[0][2] + 1.0)) < 1e-12,
      "a translated cage holding part of a captive is NOT treated as affine (approx label)")

print("\n-- Rust only: no silent Python deformation --")
saved = os.environ.get("NARWHAL_PURE_CORE")
os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "tmp", "no-such-pure-core.so")
native_surface._loaded = None
ctx, msg = run([("ring", circle)], ["ring"])
check(not ctx.added and "Rust pure core" in (msg or ""),
      f"without the Rust core CageEdit says so instead of falling back ({msg!r})")
if saved is None:
    os.environ.pop("NARWHAL_PURE_CORE", None)
else:
    os.environ["NARWHAL_PURE_CORE"] = saved
native_surface._loaded = None

real = failures
print(f"\n{checks - len(real)}/{checks} checks passed")
if real:
    for label in real:
        print("FAIL:", label)
    sys.exit(1)
print("CAGEEDIT PASSED")
