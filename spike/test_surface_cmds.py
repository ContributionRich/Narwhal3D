"""PlanarSrf, ExtrudeSrf, EdgeSrf -- closed-form gates, driven through the COMMANDS.

MEASURED (commands/planarsrf.htm, extrudesrf.htm, edgesrf.htm; prompts from the reference application:
"Select planar curves to build surface", "Extrusion distance", "Select 2, 3, or 4 open
curves"). Before these gates, none of the three commands existed (`COMMANDS` had no key for them),
so every gate below fails on that code.

Run: tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 spike/test_surface_cmds.py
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
analysis = _load("narwhal3d.analysis", "narwhal3d/analysis.py")
model = _load("narwhal3d.model", "narwhal3d/model.py")
nearest = _load("narwhal3d.nearest", "narwhal3d/nearest.py")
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


if not ob.available():
    print(f"  skip  needs OCCT ({ob.unavailable_reason()})")
    sys.exit(0)


class _Ob:
    def __init__(self, name):
        self.name = name


class Ctx:
    def __init__(self, named=()):
        self.model = model.NarwhalModel()
        self.added = []
        self.selection = []
        for nm, g in named:
            self.model.add_object(g, nm, 0)

    def add_geometry(self, geom, base_name, layer_index=None):
        nm = f"{base_name}_{len(self.added) + 1}"
        self.model.add_object(geom, nm, 0)
        self.added.append(geom)
        return nm, nm

    def geom_by_name(self, name):
        for o in self.model.file.Objects:
            if o.Attributes.Name == name:
                return o.Geometry
        return None

    def object_by_name(self, name):
        return None

    def selected_objects(self):
        return [_Ob(n) for n in self.selection]

    def active_cplane(self):
        return None

    def note_change(self, label=None):
        pass


def run(key, named, lines, select=(), opts_=()):
    ctx = Ctx(named)
    ctx.selection = list(select)
    c = type(commands.COMMANDS[key])()
    if key == "loft" and opts_:        # the native session owns Loft's options: type them
        ctx.selection = []
        c.begin(ctx)
        for k, v in opts_:
            c.feed(f"{k}={'Yes' if v is True else v}", ctx)
        ctx.selection, opts_ = list(select), ()
        msg, done = None, False
    else:
        for k, v in opts_:
            c.opt[k] = v
        msg, done = c.begin(ctx)
    for line in lines:
        if done:
            break
        msg, done = c.feed(line, ctx)
    return ctx, msg


def rel(a, b):
    return abs(a - b) / abs(b)


def area(g):
    mp = analysis.exact_mass(g, solid=False)
    if mp is not None:
        return mp["area"]
    shape = bridge.planar_face_shape(g)
    return ob.mass_properties(shape, solid=False)["area"] if shape is not None else None


def poly(pts):
    return r3.PolylineCurve([r3.Point3d(*p) for p in pts])


SQ = poly([(0, 0, 0), (10, 0, 0), (10, 10, 0), (0, 10, 0), (0, 0, 0)])
HOLE = bridge.make_circle((5, 5, 0), 2.0)
ISLAND = bridge.make_circle((5, 5, 0), 1.0)

check(all(k in commands.COMMANDS for k in ("planarsrf", "extrudesrf", "edgesrf")),
      "PlanarSrf, ExtrudeSrf and EdgeSrf are commands")

print("\n-- PlanarSrf --")
ctx, msg = run("planarsrf", [("S", SQ), ("H", HOLE)], [""], select=["S", "H"])
g = ctx.added[0] if ctx.added else None
check(len(ctx.added) == 1 and len(g.Faces) == 1 and len(g.Faces[0].Loops) == 2
      and rel(area(g), 100 - 4 * math.pi) < 1e-12,
      f"a square + a circle inside it: ONE face with a HOLE, area 100 - 4pi "
      f"({g is not None and area(g)!r}; {msg!r})")
ctx, msg = run("planarsrf", [("S", SQ), ("H", HOLE), ("I", ISLAND)], [""],
               select=["S", "H", "I"])
areas = sorted(area(x) for x in ctx.added)
check(len(ctx.added) == 2 and rel(areas[0], math.pi) < 1e-12
      and rel(areas[1], 100 - 4 * math.pi) < 1e-12,
      f"an island inside the hole is its OWN surface (pi) ({areas})")
far = poly([(20, 0, 0), (24, 0, 0), (24, 3, 0), (20, 3, 0), (20, 0, 0)])
over = poly([(8, 8, 0), (14, 8, 0), (14, 14, 0), (8, 14, 0), (8, 8, 0)])
ctx, msg = run("planarsrf", [("S", SQ), ("F", far), ("O", over)], [""], select=["S", "F", "O"])
areas = sorted(area(x) for x in ctx.added)
check(len(ctx.added) == 3 and [round(a, 9) for a in areas] == [12.0, 36.0, 100.0],
      f"separate and PARTIALLY OVERLAPPING curves each make their own surface "
      f"(MEASURED help) ({areas})")
up = poly([(0, 0, 5), (3, 0, 5), (3, 3, 5), (0, 3, 5), (0, 0, 5)])
ctx, msg = run("planarsrf", [("S", SQ), ("U", up)], [""], select=["S", "U"])
check(not ctx.added and "same plane" in msg, f"curves in two planes are refused ({msg!r})")
ctx, msg = run("planarsrf", [("L", bridge.make_line((0, 0, 0), (5, 0, 0)))], [""], select=["L"])
# MEASURED (research_all_13 #106): the open-curve refusal wording.
check(not ctx.added and msg == "No faces were made. Curve must be closed and planar.",
      f"an open curve is refused ({msg!r})")

print("\n-- ExtrudeSrf --")
holed = bridge.make_planar_srf([SQ, HOLE])[0]
V = (100 - 4 * math.pi) * 3
# MEASURED (research_preview_14 P38): the typed command defaults to Solid=No, so the solid
# cases say Solid=Yes, as the reference menu macro does.
ctx, msg = run("extrudesrf", [("holed_srf", holed)], ["holed_srf", "3"], opts_=[("Solid", True)])
e = ctx.added[0] if ctx.added else None
em = kernel.master_of(e) if e is not None else None
check(em is not None and ob.face_types(em) == {"PLANE": 6, "CYLINDER": 1} and ob.is_airtight(em)
      and rel(ob.volume(em), V) < 1e-12,
      f"the holed square by 3: {{PLANE: 6, CYLINDER: 1}}, airtight, volume (100 - 4pi) 3 "
      f"({em is not None and ob.volume(em)!r}; {msg!r})")
ctx, msg = run("extrudesrf", [("holed_srf", holed)], ["holed_srf", "3"], opts_=[("BothSides", True), ("Solid", True)])
bm = kernel.master_of(ctx.added[0]) if ctx.added else None
lo, hi = ob.tight_bbox(bm) if bm is not None else ((0, 0, 0), (0, 0, 0))
check(bm is not None and rel(ob.volume(bm), 2 * V) < 1e-12 and abs(lo[2] + 3) < 1e-9
      and abs(hi[2] - 3) < 1e-9,
      f"BothSides: twice as long, -3 .. 3 ({lo[2]:g} .. {hi[2]:g})")
ctx, msg = run("extrudesrf", [("holed_srf", holed)], ["holed_srf", "3"])
om = kernel.master_of(ctx.added[0]) if ctx.added else None
check(om is not None and ob.face_types(om) == {"PLANE": 4, "CYLINDER": 1}
      and not ob.is_airtight(om),
      f"Solid=No (the measured default): only the side surfaces, open ({om is not None and ob.face_types(om)})")
ctx, msg = run("extrudesrf", [("holed_srf", holed)], ["holed_srf", "w0,0,5"], opts_=[("Solid", True)])
pm = kernel.master_of(ctx.added[0]) if ctx.added else None
check(pm is not None and rel(ob.volume(pm), (100 - 4 * math.pi) * 5) < 1e-12,
      f"a PICKED point 5 above the surface extrudes 5 ({msg!r})")
drilled = bridge.boolean_brep(e, bridge.make_cylinder((1.5, 1.5, -1), 1.0, 5.0), "DIFFERENCE")
dm = kernel.master_of(drilled)
check(dm is not None and bridge.last_occt_decline() is None
      and rel(ob.volume(dm), V - math.pi * 3) < 1e-12,
      "it booleans exactly (minus an r1 cylinder: volume - 3pi)")
L = bridge.make_line
twist = bridge.make_edge_srf([L((0, 0, 0), (1, 0, 0)), L((1, 0, 0), (1, 1, 1)),
                              L((1, 1, 1), (0, 1, 0)), L((0, 1, 0), (0, 0, 0))])
ctx, msg = run("extrudesrf", [("twist_srf", twist)], ["twist_srf", "2"], opts_=[("Solid", True)])
tm = kernel.master_of(ctx.added[0]) if ctx.added else None
check(tm is not None and ob.is_airtight(tm) and rel(ob.volume(tm), 2.0) < 1e-9,
      f"a NON-planar surface (z = xy) goes along the CPlane Z: volume = 1 x 1 x 2 "
      f"({tm is not None and ob.volume(tm)!r}; {msg!r})")
ctx, msg = run("extrudesrf", [("holed_srf", holed)],
               ["holed_srf", "Direction", "0,0,0", "1,0,1", "4"], opts_=[("Solid", True)])
dm_dir = kernel.master_of(ctx.added[0]) if ctx.added else None
want_oblique = (100 - 4 * math.pi) * 4 / math.sqrt(2)
check(dm_dir is not None and ob.is_airtight(dm_dir)
      and ob.face_types(dm_dir) == {"PLANE": 6, "EXTRUSION": 1}
      and rel(ob.volume(dm_dir), want_oblique) < 1e-9,
      f"Direction (0,0,0)->(1,0,1), d=4: oblique prism {{PLANE:6, EXTRUSION:1}}, volume exact "
      f"({dm_dir and ob.volume(dm_dir)!r}; {msg!r})")
ctx, msg = run("extrudesrf", [("holed_srf", holed)],
               ["holed_srf", "SetBasePoint", "0,0,2", "w0,0,7"], opts_=[("Solid", True)])
dm_bp = kernel.master_of(ctx.added[0]) if ctx.added else None
check(dm_bp is not None and ob.face_types(dm_bp) == {"PLANE": 6, "CYLINDER": 1}
      and rel(ob.volume(dm_bp), (100 - 4 * math.pi) * 5) < 1e-12,
      f"SetBasePoint (0,0,2)->(0,0,7) extrudes d=5 ({msg!r})")

# SplitAtTangents on a planar face with a tangent-joined cubic NURBS edge (u=0.5, mult=2):
# verify BOTH Solid=True and default Solid=No produce strictly more lateral faces when enabled.
tan_edge = r3.NurbsCurve(3, False, 4, 6)
for idx, pt in enumerate([(0, 0, 0), (1, 0, 0), (2, 0, 0), (3, 0, 0), (4, 1, 0), (5, 2, 0)]):
    tan_edge.Points[idx] = r3.Point4d(*pt, 1.0)
for idx, kv in enumerate([0.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0, 1.0]):
    tan_edge.Knots[idx] = kv
tan_loop = [tan_edge, L((5, 2, 0), (5, 5, 0)), L((5, 5, 0), (0, 5, 0)), L((0, 5, 0), (0, 0, 0))]
tan_pc = r3.PolyCurve()
for seg in tan_loop:
    tan_pc.Append(seg)
tan_srf = bridge.make_planar_srf([tan_pc])[0]
for solid_opt, label_opt in ((True, "Solid=Yes"), (False, "Solid=No (default)")):
    ctx_no, _ = run("extrudesrf", [("tan_srf", tan_srf)], ["tan_srf", "3"],
                    opts_=[("Solid", solid_opt)])
    ctx_yes, msg_st = run("extrudesrf", [("tan_srf", tan_srf)],
                          ["tan_srf", "SplitAtTangents=Yes", "3"],
                          opts_=[("Solid", solid_opt)])
    m_no = kernel.master_of(ctx_no.added[0]) if ctx_no.added else None
    m_yes = kernel.master_of(ctx_yes.added[0]) if ctx_yes.added else None
    check(m_no is not None and m_yes is not None
          and len(ob.unique_faces(m_yes)) == len(ob.unique_faces(m_no)) + 1
          and (ob.is_airtight(m_yes) and rel(ob.volume(m_yes), 68.625) < 1e-12
               if solid_opt else
               not ob.is_airtight(m_yes)
               and rel(ob.mass_properties(m_yes, solid=False)["area"],
                       ob.mass_properties(m_no, solid=False)["area"]) < 1e-12),
          f"SplitAtTangents=Yes ({label_opt}) splits tangent NURBS edge into +1 lateral face "
          f"({m_no and len(ob.unique_faces(m_no))} -> {m_yes and len(ob.unique_faces(m_yes))}; {msg_st!r})")

# Issue #482: PlanarSrf from a PolyCurve with a line (0,0,0)->(5,0,0) + tangent arc r=2 to (7,2,0)
# + line (7,2,0)->(7,5,0) (tangent at (7,2,0) too) + closing 90-deg corners: ExtrudeSrf
# SplitAtTangents=No merges both tangent joins (3 lateral faces: 1 merged + 2 planar), while
# SplitAtTangents=Yes splits them into {PLANE: 4, CYLINDER: 1} (5 lateral faces) and records
# split_at_tangents across native recipe replay.
tan_arc_srf_loop = r3.PolyCurve()
for seg in (
    L((0, 0, 0), (5, 0, 0)),
    r3.Arc(
        r3.Point3d(5, 0, 0),
        r3.Point3d(5.0 + math.sqrt(2.0), 2.0 - math.sqrt(2.0), 0.0),
        r3.Point3d(7, 2, 0),
    ).ToNurbsCurve(),
    L((7, 2, 0), (7, 5, 0)),
    L((7, 5, 0), (0, 5, 0)),
    L((0, 5, 0), (0, 0, 0)),
):
    tan_arc_srf_loop.Append(seg)
tan_arc_srf = bridge.make_planar_srf([tan_arc_srf_loop])[0]
ctx_ta_no, _ = run("extrudesrf", [("ta_srf", tan_arc_srf)], ["ta_srf", "10"],
                   opts_=[("Solid", False)])
ctx_ta_yes, msg_ta = run("extrudesrf", [("ta_srf", tan_arc_srf)],
                         ["ta_srf", "SplitAtTangents=Yes", "10"],
                         opts_=[("Solid", False)])
m_ta_no = kernel.master_of(ctx_ta_no.added[0]) if ctx_ta_no.added else None
m_ta_yes = kernel.master_of(ctx_ta_yes.added[0]) if ctx_ta_yes.added else None
rec_ta_yes = kernel.recipe_of(ctx_ta_yes.added[0]) if ctx_ta_yes.added else None
rep_ta_yes = ob.from_recipe(rec_ta_yes) if rec_ta_yes is not None else None
want_ta_area = (5.0 + math.pi + 3.0 + 7.0 + 5.0) * 10.0
check(m_ta_no is not None and m_ta_yes is not None and rep_ta_yes is not None
      and len(ob.unique_faces(m_ta_no)) == 3
      and ob.face_types(m_ta_yes) == {"PLANE": 4, "CYLINDER": 1}
      and ob.face_types(rep_ta_yes) == {"PLANE": 4, "CYLINDER": 1}
      and (rec_ta_yes or {}).get("split_at_tangents") is True
      and rel(ob.mass_properties(m_ta_no, solid=False)["area"], want_ta_area) < 1e-12
      and rel(ob.mass_properties(m_ta_yes, solid=False)["area"], want_ta_area) < 1e-12,
      f"Issue #482 ExtrudeSrf PolyCurve tangent join: 3 merged -> {{PLANE:4, CYLINDER:1}} ({msg_ta!r})")

# Real interior C0 corner in a NURBS boundary edge splits in SplitAtTangents=No (distance & ToBoundary).
kink_edge = r3.NurbsCurve(3, False, 2, 3)
for idx, pt in enumerate([(0, 0, 0), (5, 0, 0), (5, 5, 0)]):
    kink_edge.Points[idx] = r3.Point4d(*pt, 1.0)
for idx, kv in enumerate([0.0, 0.5, 1.0]):
    kink_edge.Knots[idx] = kv
kink_loop = r3.PolyCurve()
kink_loop.Append(kink_edge)
kink_loop.Append(L((5, 5, 0), (0, 0, 0)))
kink_srf = bridge.make_planar_srf([kink_loop])[0]
ctx_kink_no, _ = run("extrudesrf", [("kink_srf", kink_srf)], ["kink_srf", "4"],
                     opts_=[("Solid", False)])
m_kink_no = kernel.master_of(ctx_kink_no.added[0]) if ctx_kink_no.added else None
rec_kink_no = kernel.recipe_of(ctx_kink_no.added[0]) if ctx_kink_no.added else None
rep_kink_no = ob.from_recipe(rec_kink_no) if rec_kink_no is not None else None
kink_wall_sq = poly([(-5, -5, 6), (10, -5, 6), (10, 10, 6), (-5, 10, 6), (-5, -5, 6)])
kink_wall = bridge.make_planar_srf([kink_wall_sq])[0]
ctx_kink_tb, _ = run("extrudesrf", [("kink_srf", kink_srf), ("Wall", kink_wall)],
                     ["kink_srf", "ToBoundary", "Wall"], opts_=[("Solid", False)])
m_kink_tb = kernel.master_of(ctx_kink_tb.added[0]) if ctx_kink_tb.added else None
check(m_kink_no is not None and rep_kink_no is not None and m_kink_tb is not None
      and len(ob.unique_faces(m_kink_no)) == 3
      and len(ob.unique_faces(rep_kink_no)) == 3
      and len(ob.unique_faces(m_kink_tb)) == 3,
      "ExtrudeSrf SplitAtTangents=No splits interior C0 corner in NURBS edge (distance, replay, ToBoundary)")

wall_sq = poly([(-5, -5, 6), (15, -5, 6), (15, 15, 6), (-5, 15, 6), (-5, -5, 6)])
wall_srf = bridge.make_planar_srf([wall_sq])[0]
ctx_tb, msg = run("extrudesrf", [("holed_srf", holed), ("Wall", wall_srf)],
                  ["holed_srf", "_ToBoundary=_Yes", "Wall"], opts_=[("Solid", True)])
g_tb = ctx_tb.added[0] if ctx_tb.added else None
dm_tb = kernel.master_of(g_tb) if g_tb is not None else None
check(dm_tb is not None and ob.is_airtight(dm_tb)
      and ob.face_types(dm_tb) == {"PLANE": 6, "CYLINDER": 1}
      and rel(ob.volume(dm_tb), (100 - 4 * math.pi) * 6) < 1e-9,
      f"ToBoundary (_ToBoundary=_Yes macro) to z=6 plane: {{PLANE:6, CYLINDER:1}}, exact volume ({msg!r})")
if g_tb is not None:
    tb_dir = tempfile.mkdtemp(prefix="issue51_srf_tb_")
    tb_path = os.path.join(tb_dir, "srf_tb.3dm")
    f_tb = r3.File3dm()
    f_tb.Objects.Add(g_tb, None)
    f_tb.Write(tb_path, 8)
    tb_back = r3.File3dm.Read(tb_path).Objects[0].Geometry
    tb_recipe = kernel.recipe_of(tb_back)
    dm_tb_back = ob.from_recipe(tb_recipe) if tb_recipe is not None else None
    check(tb_recipe is not None and dm_tb_back is not None
          and ob.face_types(dm_tb_back) == {"PLANE": 6, "CYLINDER": 1}
          and rel(ob.volume(dm_tb_back), (100 - 4 * math.pi) * 6) < 1e-9,
          f"ExtrudeSrf ToBoundary rebuilds exactly after save/reload ({tb_recipe and tb_recipe.get('kind')!r})")
    undo_oid = ctx_tb.model.object_id_by_name("Extrusion_1")
    ctx_tb.model.remove_object(undo_oid)
    check(len(ctx_tb.model.file.Objects) == 2 and ctx_tb.geom_by_name("Extrusion_1") is None,
          "ExtrudeSrf ToBoundary adds one document object (one Undo step reverts it)")

# Non-planar bicubic U x quadratic V NURBS surface with an interior C1 U knot (u=0.5, mult=2):
# SplitAtTangents=Yes must split ONLY the boundary edges (6 lateral faces for Solid=No, airtight
# 8-face solid for Solid=Yes), never splitting the surface into an interior wall, and direct
# native prism recipe replay must match.
np_ns = r3.NurbsSurface.Create(3, False, 4, 3, 6, 3)
np_z_u = (0.0, 0.2, 0.5, 0.6, 0.3, 0.0)
for i in range(6):
    for j in range(3):
        np_ns.Points[i, j] = r3.Point4d(float(i), 2.25 * j, np_z_u[i] + (0.3 if j == 1 else 0.0), 1.0)
for i, kv in enumerate((0.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0, 1.0)):
    np_ns.KnotsU[i] = kv
for j, kv in enumerate((0.0, 0.0, 1.0, 1.0)):
    np_ns.KnotsV[j] = kv
np_srf = r3.Brep.CreateFromSurface(np_ns)
ctx_np_open_no, _ = run("extrudesrf", [("np_srf", np_srf)], ["np_srf", "3"],
                        opts_=[("Solid", False)])
ctx_np_open_yes, msg_np_open = run("extrudesrf", [("np_srf", np_srf)],
                                   ["np_srf", "SplitAtTangents=Yes", "3"],
                                   opts_=[("Solid", False)])
m_np_open_no = kernel.master_of(ctx_np_open_no.added[0]) if ctx_np_open_no.added else None
m_np_open_yes = kernel.master_of(ctx_np_open_yes.added[0]) if ctx_np_open_yes.added else None
rec_np_open_yes = kernel.recipe_of(ctx_np_open_yes.added[0]) if ctx_np_open_yes.added else None
rep_np_open_yes = ob.from_recipe(rec_np_open_yes) if rec_np_open_yes is not None else None
rep_np_open_no = (ob.from_recipe(dict(rec_np_open_yes, split_at_tangents=False))
                  if rec_np_open_yes is not None else None)
check(m_np_open_no is not None and m_np_open_yes is not None
      and len(ob.unique_faces(m_np_open_no)) == 4
      and len(ob.unique_faces(m_np_open_yes)) == 6
      and not ob.is_airtight(m_np_open_yes)
      and rep_np_open_yes is not None and rep_np_open_no is not None
      and len(ob.unique_faces(rep_np_open_no)) == 4
      and len(ob.unique_faces(rep_np_open_yes)) == 6,
      f"non-planar C1 NURBS ExtrudeSrf SplitAtTangents=Yes (Solid=No): 4 -> 6 lateral faces, "
      f"no interior wall, native replay matches ({m_np_open_no and len(ob.unique_faces(m_np_open_no))} "
      f"-> {m_np_open_yes and len(ob.unique_faces(m_np_open_yes))}; {msg_np_open!r})")
ctx_np_sol, msg_np_sol = run("extrudesrf", [("np_srf", np_srf)],
                             ["np_srf", "SplitAtTangents=Yes", "3"],
                             opts_=[("Solid", True)])
m_np_sol = kernel.master_of(ctx_np_sol.added[0]) if ctx_np_sol.added else None
rec_np_sol = kernel.recipe_of(ctx_np_sol.added[0]) if ctx_np_sol.added else None
rep_np_sol = ob.from_recipe(rec_np_sol) if rec_np_sol is not None else None
check(m_np_sol is not None and ob.is_airtight(m_np_sol)
      and len(ob.unique_faces(m_np_sol)) == 8
      and rel(ob.volume(m_np_sol), 67.5) < 1e-9
      and rep_np_sol is not None and ob.is_airtight(rep_np_sol)
      and len(ob.unique_faces(rep_np_sol)) == 8
      and rel(ob.volume(rep_np_sol), 67.5) < 1e-9,
      f"non-planar C1 NURBS ExtrudeSrf SplitAtTangents=Yes (Solid=Yes): airtight 8-face solid, "
      f"vol=67.5, native replay matches ({m_np_sol and len(ob.unique_faces(m_np_sol))}; {msg_np_sol!r})")

# Registered gate coverage for native ExtrudeCrv SplitAtTangents + ToBoundary replay:
ctx_crv_no, _ = run("extrudecrv", [("Tan", tan_edge)], ["Tan", "2"])
ctx_crv_yes, msg_crv_st = run("extrudecrv", [("Tan", tan_edge)],
                              ["Tan", "SplitAtTangents=Yes", "2"])
m_crv_no = kernel.master_of(ctx_crv_no.added[0]) if ctx_crv_no.added else None
m_crv_yes = kernel.master_of(ctx_crv_yes.added[0]) if ctx_crv_yes.added else None
rec_crv_yes = kernel.recipe_of(ctx_crv_yes.added[0]) if ctx_crv_yes.added else None
rep_crv_yes = ob.from_recipe(rec_crv_yes) if rec_crv_yes is not None else None
check(m_crv_no is not None and m_crv_yes is not None and rep_crv_yes is not None
      and ob.face_types(m_crv_no) == {"EXTRUSION": 1}
      and ob.face_types(m_crv_yes) == {"EXTRUSION": 2}
      and ob.face_types(rep_crv_yes) == {"EXTRUSION": 2},
      f"ExtrudeCrv SplitAtTangents=Yes splits tangent NURBS spans and replays natively "
      f"({m_crv_no and ob.face_types(m_crv_no)} -> {m_crv_yes and ob.face_types(m_crv_yes)}; {msg_crv_st!r})")
ctx_crv_tb, msg_crv_tb = run("extrudecrv", [("Hole", HOLE), ("Wall", wall_srf)],
                             ["Hole", "ToBoundary", "Wall"])
g_crv_tb = ctx_crv_tb.added[0] if ctx_crv_tb.added else None
m_crv_tb = kernel.master_of(g_crv_tb) if g_crv_tb is not None else None
rec_crv_tb = kernel.recipe_of(g_crv_tb) if g_crv_tb is not None else None
rep_crv_tb = ob.from_recipe(rec_crv_tb) if rec_crv_tb is not None else None
check(m_crv_tb is not None and rep_crv_tb is not None
      and (rec_crv_tb or {}).get("kind") == "extrude_to_boundary"
      and ob.is_airtight(m_crv_tb) and ob.is_airtight(rep_crv_tb)
      and ob.face_types(m_crv_tb) == {"CYLINDER": 1, "PLANE": 2}
      and ob.face_types(rep_crv_tb) == {"CYLINDER": 1, "PLANE": 2}
      and rel(ob.volume(m_crv_tb), math.pi * 4.0 * 6.0) < 1e-9
      and rel(ob.volume(rep_crv_tb), math.pi * 4.0 * 6.0) < 1e-9,
      f"ExtrudeCrv ToBoundary to z=6 plane builds and replays exact cylinder ({msg_crv_tb!r})")

# ToBoundary direction pointing AWAY from the boundary must refuse by name with zero doc change:
ctx_crv_away, msg_crv_away = run(
    "extrudecrv", [("Hole", HOLE), ("Wall", wall_srf)],
    ["Hole", "Direction", "0,0,0", "0,0,-1", "ToBoundary", "Wall"],
)
check(len(ctx_crv_away.added) == 0 and len(ctx_crv_away.model.file.Objects) == 2
      and "not reached" in (msg_crv_away or "").lower(),
      f"ExtrudeCrv ToBoundary pointing away from boundary refuses by name with zero doc change ({msg_crv_away!r})")
ctx_srf_away, msg_srf_away = run(
    "extrudesrf", [("holed_srf", holed), ("Wall", wall_srf)],
    ["holed_srf", "Direction", "0,0,0", "0,0,-1", "ToBoundary", "Wall"],
    opts_=[("Solid", True)],
)
check(len(ctx_srf_away.added) == 0 and len(ctx_srf_away.model.file.Objects) == 2
      and "not reached" in (msg_srf_away or "").lower(),
      f"ExtrudeSrf ToBoundary pointing away from boundary refuses by name with zero doc change ({msg_srf_away!r})")

# Wavy boundary straddling z=0 splits the extrusion into >=2 pieces touching the profile:
# must refuse explicitly as ambiguous with zero doc change (never depend on map iteration order).
wavy_ns = r3.NurbsSurface.Create(3, False, 3, 2, 5, 2)
wavy_x = (-2.0, 1.5, 5.0, 8.5, 12.0)
wavy_z = (3.0, 3.0, -5.0, 3.0, 3.0)
wavy_y = (-2.0, 12.0)
for i in range(5):
    for j in range(2):
        wavy_ns.Points[i, j] = r3.Point4d(wavy_x[i], wavy_y[j], wavy_z[i], 1.0)
for i, kv in enumerate((0.0, 0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0, 1.0)):
    wavy_ns.KnotsU[i] = kv
for j, kv in enumerate((0.0, 1.0)):
    wavy_ns.KnotsV[j] = kv
wavy_srf = r3.Brep.CreateFromSurface(wavy_ns)
wavy_sq = poly([(0, 0, 0), (10, 0, 0), (10, 10, 0), (0, 10, 0), (0, 0, 0)])
ctx_wavy_crv, msg_wavy_crv = run(
    "extrudecrv", [("Sq", wavy_sq), ("Wavy", wavy_srf)],
    ["Sq", "ToBoundary", "Wavy"],
)
check(len(ctx_wavy_crv.added) == 0 and len(ctx_wavy_crv.model.file.Objects) == 2
      and "ambiguous" in (msg_wavy_crv or "").lower(),
      f"ExtrudeCrv ToBoundary refuses wavy multi-piece anchor touch as ambiguous ({msg_wavy_crv!r})")
ctx_wavy_srf, msg_wavy_srf = run(
    "extrudesrf", [("holed_srf", holed), ("Wavy", wavy_srf)],
    ["holed_srf", "ToBoundary", "Wavy"],
    opts_=[("Solid", True)],
)
check(len(ctx_wavy_srf.added) == 0 and len(ctx_wavy_srf.model.file.Objects) == 2
      and "ambiguous" in (msg_wavy_srf or "").lower(),
      f"ExtrudeSrf ToBoundary refuses wavy multi-piece anchor touch as ambiguous ({msg_wavy_srf!r})")

print("\n-- Loft --")
# MEASURED before: the command lofted exactly two named curves with a ruled surface and
# had no options, so three circles could not be lofted at all.
rings = [("r1", bridge.make_circle((0, 0, 0), 5)), ("r2", bridge.make_circle((0, 0, 10), 8)),
         ("r3", bridge.make_circle((0, 0, 20), 4))]
ctx, msg = run("loft", rings, [""], select=["r1", "r2", "r3"])
lm = kernel.master_of(ctx.added[0]) if ctx.added else None
check(lm is not None and kernel.honesty_problem(ctx.added[0]) is None
      and "Normal" in (msg or "") and "3 curves" in (msg or ""),
      f"three circles loft into one exact Normal surface ({msg!r})")
if lm is not None:
    from OCP.BRepExtrema import BRepExtrema_DistShapeShape
    from OCP.BRepBuilderAPI import BRepBuilderAPI_MakeVertex
    from OCP.gp import gp_Pnt
    gap = BRepExtrema_DistShapeShape(
        BRepBuilderAPI_MakeVertex(gp_Pnt(8, 0, 10)).Vertex(), lm).Value()
    check(gap < 1e-6, f"the surface passes through the middle circle (gap {gap:.2e})")
ctx, msg = run("loft", rings, [""], select=["r1", "r2", "r3"], opts_=[("Style", "Loose")])
loose = kernel.master_of(ctx.added[0]) if ctx.added else None
if loose is not None:
    gap = BRepExtrema_DistShapeShape(
        BRepBuilderAPI_MakeVertex(gp_Pnt(8, 0, 10)).Vertex(), loose).Value()
    check(gap > 0.5, f"Style=Loose is a different surface that leaves the middle curve ({gap:.2f})")
else:
    check(False, f"Style=Loose builds ({msg!r})")
# Closed=Yes requires >= 3 curves and builds an exact periodic closed surface.
torus_rings = []
for idx, ang in enumerate((0.0, 0.5 * math.pi, math.pi, 1.5 * math.pi)):
    ring = r3.Circle(r3.Point3d(0.0, 0.0, 0.0), 3.0).ToNurbsCurve()
    ring = bridge.transform_geometry(
        ring, r3.Transform.Rotation(0.5 * math.pi, r3.Vector3d(1.0, 0.0, 0.0), r3.Point3d(0.0, 0.0, 0.0)))
    ring = bridge.transform_geometry(ring, r3.Transform.Translation(10.0, 0.0, 0.0))
    if ang != 0.0:
        ring = bridge.transform_geometry(
            ring, r3.Transform.Rotation(ang, r3.Vector3d(0.0, 0.0, 1.0), r3.Point3d(0.0, 0.0, 0.0)))
    torus_rings.append((f"t{idx}", ring))
ctx, msg = run("loft", torus_rings, [""], select=["t0", "t1", "t2", "t3"], opts_=[("Closed", True)])
cm = kernel.master_of(ctx.added[0]) if ctx.added else None
check(cm is not None and kernel.honesty_problem(ctx.added[0]) is None
      and "Closed" in (msg or "") and ob.face_types(cm) == {"BSPLINE": 1},
      f"Closed=Yes with 4 ring curves builds an exact closed surface ({msg!r})")
ctx, msg = run("loft", torus_rings[:2], [""], select=["t0", "t1"], opts_=[("Closed", True)])
check(not ctx.added and "at least 3" in (msg or "").lower(),
      f"Closed=Yes with <3 curves is refused ({msg!r})")
ctx, msg = run("loft", rings, ["r1", "Point", "0,0,10"])
pm = kernel.master_of(ctx.added[0]) if ctx.added else None
check(pm is not None and kernel.honesty_problem(ctx.added[0]) is None
      and "Point" in (msg or ""),
      f"Loft Point tapers a circle to an exact apex surface ({msg!r})")
if pm is not None:
    from OCP.BRep import BRep_Tool
    from OCP.TopAbs import TopAbs_EDGE
    from OCP.TopExp import TopExp_Explorer
    from OCP.TopoDS import TopoDS
    degen_edges = 0
    exp_e = TopExp_Explorer(pm, TopAbs_EDGE)
    while exp_e.More():
        edge = TopoDS.Edge_s(exp_e.Current()) if hasattr(TopoDS, "Edge_s") else TopoDS.Edge(exp_e.Current())
        if BRep_Tool.Degenerated_s(edge):
            degen_edges += 1
        exp_e.Next()
    check(degen_edges == 1, f"Point-tapered loft has 1 degenerate apex edge in OCCT (got {degen_edges})")
ctx, msg = run("loft", rings, ["Closed=Yes", "Point"])
check(not ctx.added and "cannot be used together" in (msg or "").lower(),
      f"Closed=Yes and Point cannot be combined ({msg!r})")
ctx, msg = run("loft", rings[:1] + [("l1", L((0, 0, 5), (5, 0, 5)))], [""], select=["r1", "l1"])
check(not ctx.added and "all open or all closed" in (msg or ""),
      f"mixing open and closed curves is refused ({msg!r})")
ctx, msg = run("loft", rings[:1], [""], select=["r1"])
check(not ctx.added and "at least two" in (msg or ""), f"one curve is refused ({msg!r})")

print("\n-- SrfPt --")
_load("narwhal3d.surface_commands", "narwhal3d/surface_commands.py")
ctx, msg = run("srfpt", [], ["0,0,0", "10,0,0", "10,10,4", "0,10,0"])
sm = kernel.master_of(ctx.added[0]) if ctx.added else None
check(sm is not None and len(ob.unique_faces(sm)) == 1 and not ob.is_airtight(sm)
      and kernel.honesty_problem(ctx.added[0]) is None,
      f"four corners make one exact open surface ({msg!r})")
if sm is not None:
    from OCP.BRepExtrema import BRepExtrema_DistShapeShape
    from OCP.BRepBuilderAPI import BRepBuilderAPI_MakeVertex
    from OCP.gp import gp_Pnt

    def gap_to(point, shape):
        return BRepExtrema_DistShapeShape(
            BRepBuilderAPI_MakeVertex(gp_Pnt(*point)).Vertex(), shape).Value()

    corners = max(gap_to(p, sm) for p in ((0, 0, 0), (10, 0, 0), (10, 10, 4), (0, 10, 0)))
    # Bilinear: the centre is the average of the four corners, (5, 5, 1); a planar
    # triangle fan through the corners would put it at z=0 or z=2 instead.
    check(corners < 1e-9 and gap_to((5, 5, 1), sm) < 1e-9,
          f"it passes through every corner and is bilinear (centre gap {gap_to((5, 5, 1), sm):.1e})")
    # Corners are joined in picking order, 1-2-3-4: the midpoint of side 2-3 is on the
    # surface. Joining them out of order gives a twisted bowtie with the same corners
    # and the same centre, which only this check can tell apart.
    check(gap_to((10, 5, 2), sm) < 1e-9,
          f"its sides join the corners in picking order (side 2-3 gap {gap_to((10, 5, 2), sm):.1e})")
ctx, msg = run("srfpt", [], ["0,0,0", "4,0,0", "0,3,0", ""])
tm = (kernel.master_of(ctx.added[0]) or bridge._occt_operand(ctx.added[0])) if ctx.added else None
tri_area = ob.mass_properties(tm, solid=False)["area"] if tm is not None else None
check(tri_area is not None and abs(tri_area - 6.0) < 1e-9,
      f"Enter at the fourth corner makes the exact triangle, area 6 ({tri_area}; {msg!r})")
ctx, msg = run("srfpt", [], ["0,0,0", "1,0,0", "2,0,0", ""])
check(not ctx.added and "in a line" in (msg or ""), f"collinear corners are refused ({msg!r})")

print("\n-- EdgeSrf --")
ctx, msg = run("edgesrf", [("a", L((0, 0, 0), (1, 0, 0))), ("b", L((1, 1, 1), (1, 0, 0))),
                           ("c", L((0, 1, 0), (1, 1, 1))), ("d", L((0, 0, 0), (0, 1, 0)))],
               [""], select=["a", "c", "b", "d"])
g = ctx.added[0] if ctx.added else None
f = g.Faces[0] if g is not None else None
dev = max(abs(p.Z - p.X * p.Y) for p in
          (f.PointAt(f.Domain(0).T0 + (f.Domain(0).T1 - f.Domain(0).T0) * i / 10,
                     f.Domain(1).T0 + (f.Domain(1).T1 - f.Domain(1).T0) * j / 10)
           for i in range(11) for j in range(11))) if f is not None else math.inf
check(dev < 1e-12, f"four lines of a twisted square, picked out of order and direction: "
                   f"z = xy exactly (max {dev:.1e}; {msg!r})")
R, H = 5.0, 9.0
a0 = bridge.make_arc((R, 0, 0), (R / math.sqrt(2), R / math.sqrt(2), 0), (0, R, 0))
a1 = bridge.make_arc((R, 0, H), (R / math.sqrt(2), R / math.sqrt(2), H), (0, R, H))
ctx, msg = run("edgesrf", [("A", a0), ("B", a1)], [""], select=["A", "B"])
g = ctx.added[0] if ctx.added else None
f = g.Faces[0] if g is not None else None
dev = max(abs(math.hypot(p.X, p.Y) - R) for p in
          (f.PointAt(f.Domain(0).T0 + (f.Domain(0).T1 - f.Domain(0).T0) * i / 10,
                     f.Domain(1).T0 + (f.Domain(1).T1 - f.Domain(1).T0) * j / 10)
           for i in range(11) for j in range(11))) if f is not None else math.inf
check(dev < 1e-12 and rel(area(g), math.pi / 2 * R * H) < 1e-9,
      f"two arcs: the quarter CYLINDER (every point 5 from the axis, max {dev:.1e}; area "
      f"pi R H / 2 = {math.pi / 2 * R * H:.6f}, got {g is not None and area(g)!r})")
a1r = a1.Duplicate()
a1r.Reverse()
ctx, msg = run("edgesrf", [("A", a0), ("B", a1r)], [""], select=["A", "B"])
g = ctx.added[0] if ctx.added else None
f = g.Faces[0] if g is not None else None
dev = max(abs(math.hypot(p.X, p.Y) - R) for p in
          (f.PointAt(f.Domain(0).T0 + (f.Domain(0).T1 - f.Domain(0).T0) * i / 10,
                     f.Domain(1).T0 + (f.Domain(1).T1 - f.Domain(1).T0) * j / 10)
           for i in range(11) for j in range(11))) if f is not None else math.inf
check(dev < 1e-12, f"...the same with the second arc picked REVERSED (not a twisted "
                   f"surface: max {dev:.1e})")
bend = [bridge.make_arc((0, 0, 0), (0.5, -0.3, 0.2), (1, 0, 0)),
        bridge.make_arc((1, 0, 0), (1.3, 0.5, -0.2), (1, 1, 0)),
        bridge.make_arc((1, 1, 0), (0.5, 1.3, 0.2), (0, 1, 0)),
        bridge.make_arc((0, 1, 0), (-0.3, 0.5, -0.2), (0, 0, 0))]
g = bridge.make_edge_srf(bend)
worst = 0.0
for ei in range(len(g.Edges)):
    e_ = g.Edges[ei]
    for k in range(21):
        p = e_.PointAt(e_.Domain.T0 + (e_.Domain.T1 - e_.Domain.T0) * k / 20)
        worst = max(worst, min(nearest.closest_point_on_curve(c, (p.X, p.Y, p.Z)).distance
                               for c in bend))
check(worst < 1e-9, f"\"the edges ... precisely match the input curves\": 4 arcs, every "
                    f"surface edge ON an input arc (max {worst:.1e})")
tri = bridge.make_edge_srf([L((0, 0, 0), (1, 0, 0)), L((1, 0, 0), (0, 1, 0)),
                            L((0, 1, 0), (0, 0, 0))])
check(rel(area(tri), 0.5) < 1e-9, f"three lines: the triangle, area 1/2 ({area(tri)!r})")
for label, lines, sel, word in (
        ("one curve", [("a", L((0, 0, 0), (1, 0, 0)))], ["a"], "2, 3 or 4"),
        ("a closed curve", [("a", L((0, 0, 0), (1, 0, 0))), ("c", HOLE)], ["a", "c"], "OPEN"),
        ("curves that do not meet", [("a", L((0, 0, 0), (1, 0, 0))),
                                     ("b", L((5, 5, 0), (6, 5, 0))),
                                     ("c", L((0, 9, 0), (1, 9, 0)))], ["a", "b", "c"],
         "do not meet")):
    ctx, msg = run("edgesrf", lines, [""], select=sel)
    check(not ctx.added and word in (msg or ""), f"{label} is refused ({msg!r})")

print("\n-- save + reload rebuilds them (recipes: prism, edge_surface, planar_face) --")
TMP = tempfile.mkdtemp(prefix="g91_")
f3 = r3.File3dm()
keep = [e, twist, bridge.make_edge_srf([a0, a1])]
want = [ob.face_types(kernel.master_of(x)) for x in keep]
wv = ob.volume(kernel.master_of(e))
for x in keep:
    f3.Objects.Add(x, None)
path = os.path.join(TMP, "g91.3dm")
f3.Write(path, 8)
kernel.forget_masters()
back = [o.Geometry for o in r3.File3dm.Read(path).Objects]
restored, lost = bridge.rehydrate_document(back)
got = [ob.face_types(kernel.master_of(x)) if kernel.master_of(x) is not None else None
       for x in back]
check(restored == 3 and lost == 0 and got == want
      and abs(ob.volume(kernel.master_of(back[0])) - wv) < 1e-9,
      f"ExtrudeSrf and EdgeSrf results rebuild from their recipes ({restored}/{lost}; {got})")

print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    for f_ in failures:
        print("FAIL:", f_)
    sys.exit(1)
print("PLANARSRF / EXTRUDESRF / EDGESRF PASSED")
