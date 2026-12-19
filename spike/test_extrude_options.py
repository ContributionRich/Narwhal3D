"""ExtrudeCrv options and shared exact profile regions.

MEASURED (commands/extrudecrv.htm, extrudecrvtapered.htm; the reference application's macros
`!_ExtrudeCrv _Pause _Solid=_Yes`, prompt "Base point for direction"). Earlier
ExtrudeCrv had NO options (each answered "not an option") and refused an open curve;
ExtrudeCrvTapered did not exist. Every gate below fails on that code.

Run: tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 spike/test_extrude_options.py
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
model = _load("narwhal3d.model", "narwhal3d/model.py")
_load("narwhal3d.options", "narwhal3d/options.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")
preview = _load("narwhal3d.preview", "narwhal3d/preview.py")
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
    print(f"  skip  extrusion tests need OCCT ({ob.unavailable_reason()})")
    sys.exit(0)


class Ctx:
    def __init__(self, named, selected=()):
        self.model = model.NarwhalModel()
        self.added = []
        self._selected = list(selected)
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
        return [types.SimpleNamespace(name=name) for name in self._selected]

    def select_by_names(self, names):
        self._selected = list(names)

    def active_cplane(self):
        return None

    def note_change(self, label=None):
        pass


def run(key, named, lines, selected=()):
    ctx = Ctx(named, selected=selected)
    c = type(commands.COMMANDS[key])()
    msg, done = c.begin(ctx)
    last = msg
    for line in lines:
        if done:
            break
        msg, done = c.feed(line, ctx)
        last = msg or last
    g = ctx.added[0] if ctx.added else None
    return g, (kernel.master_of(g) if g is not None else None), last, ctx


def rel(a, b):
    return abs(a - b) / abs(b)


def area(shape):
    return ob.mass_properties(shape, solid=False)["area"]


CIRC = bridge.make_circle((0, 0, 0), 3.0)
SQ = r3.PolylineCurve([r3.Point3d(*p) for p in
                       [(0, 0, 0), (10, 0, 0), (10, 10, 0), (0, 10, 0), (0, 0, 0)]])
C5 = bridge.make_circle((0, 0, 0), 5.0)

print("-- ExtrudeCrv --")
g, m, msg, _ = run("extrudecrv", [("Prof", CIRC)], ["Prof", "BothSides", "5"])
lo, hi = ob.tight_bbox(m) if m is not None else ((0, 0, 0), (0, 0, 0))
check(m is not None and ob.face_types(m) == {"CYLINDER": 1, "PLANE": 2}
      and abs(lo[2] + 5) < 1e-9 and abs(hi[2] - 5) < 1e-9
      and rel(ob.volume(m), 2 * math.pi * 9 * 5) < 1e-12,
      f"BothSides: z -5 .. 5, volume 2 pi r^2 h, {{CYLINDER: 1, PLANE: 2}} ({msg!r})")
g, m, msg, _ = run("extrudecrv", [("Prof", CIRC)], ["Prof", "Solid=No", "5"])
check(m is not None and ob.face_types(m) == {"CYLINDER": 1} and not ob.is_airtight(m)
      and rel(area(m), 2 * math.pi * 3 * 5) < 1e-12,
      f"Solid=No: the open wall only, area 2 pi r h ({m is not None and ob.face_types(m)})")
g, m, msg, _ = run("extrudecrv", [("Prof", bridge.make_line((0, 0, 0), (4, 0, 0)))],
                       ["Prof", "2"])
check(m is not None and ob.face_types(m) == {"PLANE": 1} and rel(area(m), 8.0) < 1e-12,
      f"an OPEN curve extrudes to a surface (along the CPlane Z): area 4 x 2 ({msg!r})")
g, m, msg, _ = run("extrudecrv", [("Prof", CIRC)],
                       ["Prof", "Direction", "0,0,0", "1,0,1", "4"])
want = math.pi * 9 * 4 / math.sqrt(2)
check(m is not None and ob.is_airtight(m) and rel(ob.volume(m), want) < 1e-9,
      f"Direction (0,0,0) -> (1,0,1), distance 4: an OBLIQUE prism, volume pi r^2 4 cos 45 "
      f"({m is not None and ob.volume(m)!r} vs {want!r}; {msg!r})")
lo, hi = ob.tight_bbox(m) if m is not None else ((0, 0, 0), (0, 0, 0))
check(m is not None and abs(hi[2] - 4 / math.sqrt(2)) < 1e-9 and abs(hi[0] - (3 + 4 / math.sqrt(2)))
      < 1e-9, f"...leaning along +X as picked ({hi})")
# Bug #63: "extruding required i typed a negative number to extrude up". MEASURED: a
# CLOCKWISE curve's plane normal is -Z, so +5 went down. A positive distance goes to the
# CPlane's Z side whichever way the curve was drawn -- on BOTH routes.
SQ_CW = r3.PolylineCurve([r3.Point3d(*p) for p in
                          [(0, 0, 0), (0, 10, 0), (10, 10, 0), (10, 0, 0), (0, 0, 0)]])
check(bridge.profile_normal(SQ_CW)[2] < 0 and bridge.profile_normal(SQ)[2] > 0,
      "(the input really is wound both ways: the clockwise square's own normal is -Z)")
for label, prof, extra in (("clockwise", SQ_CW, []), ("counter-clockwise", SQ, []),
                           ("clockwise, an option set", SQ_CW, ["BothSides=No", "Solid=No"])):
    g, m, msg, _ = run("extrudecrv", [("Prof", prof)], ["Prof"] + extra + ["5"])
    bb = g.GetBoundingBox() if g is not None else None
    check(bb is not None and abs(bb.Min.Z) < 1e-9 and abs(bb.Max.Z - 5) < 1e-9,
          f"bug #63: a {label} curve extruded by +5 goes UP, z 0..5 "
          f"({bb and (bb.Min.Z, bb.Max.Z)}; {msg!r})")
_c = type(commands.COMMANDS["extrudecrv"])()
_c.args = [["Prof"]]
_ax = _c.axis_constraint(None, resolve=lambda n: SQ_CW)
check(_ax is not None and _ax[1][2] > 0.99,
      f"...and a click is measured along +Z for it too (the axis {_ax and _ax[1]})")
# (no preview check: the preview follows the CURSOR whichever way the normal points --
# mutation-tested, it cannot see this bug; the typed distance is what went wrong)

g, m, msg, ctx = run("extrudecrv", [("Prof", CIRC)],
                         ["Prof", "DeleteInput=Yes", "5"])
check(ctx.geom_by_name("Prof") is None and g is not None,
      "DeleteInput=Yes removes the curve, and the extrusion is made")
g, m, msg, _ = run("extrudecrv", [("Prof", CIRC)], ["Prof", "5"])
# MEASURED (bridge.make_extrusion, 06f470d7): the plain route shares ExtrudeCrv's ONE exact
# OCCT builder, so it carries a master and the same recipe schema (both=False) as the options.
plain_recipe = kernel.recipe_of(g) or {}
check(g is not None and plain_recipe.get("kind") == "extrusion"
      and plain_recipe.get("both") is False and plain_recipe.get("solid") is True
      and m is not None and ob.is_airtight(m)
      and ob.face_types(m) == {"CYLINDER": 1, "PLANE": 2}
      and rel(ob.volume(m), math.pi * 9 * 5) < 1e-12,
      "no options: the plain route is the shared exact builder -- an airtight "
      "{CYLINDER:1, PLANE:2} solid of volume pi r^2 h with its extrusion recipe")
g, m, msg, _ = run("extrudecrv", [("Prof", CIRC)], ["Prof", "Output=SubD"])
check("not implemented" in (msg or ""), f"Output=SubD says so ({msg!r})")

# SetBasePoint: distance measured from picked base point (0,0,2) to picked target (0,0,7) -> h=5
g, m, msg, _ = run("extrudecrv", [("Prof", CIRC)],
                   ["Prof", "SetBasePoint", "0,0,2", "0,0,7"])
bb_bp = g.GetBoundingBox() if g is not None else None
check(bb_bp is not None and abs(bb_bp.Min.Z) < 1e-9 and abs(bb_bp.Max.Z - 5.0) < 1e-9,
      f"SetBasePoint (0,0,2) -> (0,0,7) extrudes h=5 ({bb_bp and (bb_bp.Min.Z, bb_bp.Max.Z)}; {msg!r})")

# SplitAtTangents: two cubic NURBS spans meeting tangentially at u=0.5 (mult=2 == degree-1)
tan_crv = r3.NurbsCurve(3, False, 4, 6)
for idx, pt in enumerate([(0, 0, 0), (1, 0, 0), (2, 0, 0), (3, 0, 0), (4, 1, 0), (5, 2, 0)]):
    tan_crv.Points[idx] = r3.Point4d(*pt, 1.0)
for idx, kv in enumerate([0.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0, 1.0]):
    tan_crv.Knots[idx] = kv
_, m_no_split, _, _ = run("extrudecrv", [("Tan", tan_crv)], ["Tan", "2"])
_, m_split, msg_split, _ = run("extrudecrv", [("Tan", tan_crv)],
                               ["Tan", "SplitAtTangents=Yes", "2"])
check(m_no_split is not None and m_split is not None
      and len(ob.unique_faces(m_no_split)) == 1
      and len(ob.unique_faces(m_split)) == 2
      and ob.face_types(m_no_split) == {"EXTRUSION": 1}
      and ob.face_types(m_split) == {"EXTRUSION": 2}
      and rel(area(m_split), area(m_no_split)) < 1e-12,
      f"SplitAtTangents=Yes splits tangent-joined NURBS spans into 2 lateral EXTRUSION faces "
      f"({m_no_split and ob.face_types(m_no_split)} -> "
      f"{m_split and ob.face_types(m_split)}; {msg_split!r})")

# Issue #482: PolyCurve line (0,0,0)->(5,0,0) + tangent arc r=2 turning 90 deg to (7,2,0),
# extruded 10: SplitAtTangents=Yes -> {PLANE:1, CYLINDER:1} sharing joined edge,
# SplitAtTangents=No -> 1 merged lateral face, exact lateral area (5 + pi)*10 in both modes,
# save/reload preserves split_at_tangents, and real 90-deg corner splits in both modes (OURS).
tan_pc_482 = r3.PolyCurve()
tan_pc_482.Append(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(5, 0, 0)))
tan_pc_482.Append(r3.Arc(
    r3.Point3d(5, 0, 0),
    r3.Point3d(5.0 + math.sqrt(2.0), 2.0 - math.sqrt(2.0), 0.0),
    r3.Point3d(7, 2, 0),
).ToNurbsCurve())
want_area_482 = (5.0 + math.pi) * 10.0
_, m_pc_no, _, _ = run("extrudecrv", [("TanPC", tan_pc_482)], ["TanPC", "10"])
g_pc_yes, m_pc_yes, msg_pc_yes, _ = run("extrudecrv", [("TanPC", tan_pc_482)],
                                        ["TanPC", "SplitAtTangents=Yes", "10"])
rec_pc_yes = kernel.recipe_of(g_pc_yes) or {} if g_pc_yes is not None else {}
check(m_pc_no is not None and m_pc_yes is not None
      and len(ob.unique_faces(m_pc_no)) == 1
      and ob.face_types(m_pc_yes) == {"PLANE": 1, "CYLINDER": 1}
      and rec_pc_yes.get("split_at_tangents") is True
      and rel(area(m_pc_no), want_area_482) < 1e-12
      and rel(area(m_pc_yes), want_area_482) < 1e-12,
      f"Issue #482 PolyCurve line+tangent-arc extrude 10: 1 merged face -> {{PLANE:1, CYLINDER:1}}, "
      f"exact area (5+pi)*10 ({m_pc_no and ob.face_types(m_pc_no)} -> "
      f"{m_pc_yes and ob.face_types(m_pc_yes)}; {msg_pc_yes!r})")
if g_pc_yes is not None:
    st_dir = tempfile.mkdtemp(prefix="issue482_st_")
    st_path = os.path.join(st_dir, "st.3dm")
    f_st = r3.File3dm()
    f_st.Objects.Add(g_pc_yes, None)
    f_st.Write(st_path, 8)
    kernel.forget_masters()
    st_back = r3.File3dm.Read(st_path).Objects[0].Geometry
    restored_st, lost_st = bridge.rehydrate_document([st_back])
    m_st_back = kernel.master_of(st_back)
    rec_st_back = kernel.recipe_of(st_back) or {}
    check(restored_st == 1 and lost_st == 0 and m_st_back is not None
          and ob.face_types(m_st_back) == {"PLANE": 1, "CYLINDER": 1}
          and rec_st_back.get("split_at_tangents") is True
          and rel(area(m_st_back), want_area_482) < 1e-12,
          f"Issue #482 PolyCurve SplitAtTangents=Yes survives save/reload ({restored_st}/{lost_st})")
corner_pc_482 = r3.PolyCurve()
corner_pc_482.Append(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(5, 0, 0)))
corner_pc_482.Append(r3.LineCurve(r3.Point3d(5, 0, 0), r3.Point3d(5, 5, 0)))
_, m_c_no, _, _ = run("extrudecrv", [("CornerPC", corner_pc_482)], ["CornerPC", "10"])
_, m_c_yes, _, _ = run("extrudecrv", [("CornerPC", corner_pc_482)],
                       ["CornerPC", "SplitAtTangents=Yes", "10"])
check(m_c_no is not None and m_c_yes is not None
      and ob.face_types(m_c_no) == {"PLANE": 2}
      and ob.face_types(m_c_yes) == {"PLANE": 2},
      "Issue #482: 90-deg corner PolyCurve splits into {PLANE:2} in both modes (OURS)")

# ToBoundary: exact OCCT boolean split against a planar boundary at z=6, plus save/reload + single Undo
WALL_SQ = r3.PolylineCurve([r3.Point3d(*p) for p in
                            [(-10, -10, 6), (10, -10, 6), (10, 10, 6), (-10, 10, 6), (-10, -10, 6)]])
WALL_SRF = bridge.make_planar_srf([WALL_SQ])[0]
g_tb, m_tb, msg_tb, ctx_tb = run("extrudecrv", [("Prof", CIRC), ("Wall", WALL_SRF)],
                                 ["Prof", "ToBoundary", "Wall"])
tb_recipe = kernel.recipe_of(g_tb) or {} if g_tb is not None else {}
check(m_tb is not None and ob.is_airtight(m_tb)
      and ob.face_types(m_tb) == {"CYLINDER": 1, "PLANE": 2}
      and rel(ob.volume(m_tb), math.pi * 9.0 * 6.0) < 1e-9
      and tb_recipe.get("kind") == "extrude_to_boundary",
      f"ToBoundary to z=6 plane: exact cylinder volume pi r^2 6, recipe extrude_to_boundary ({msg_tb!r})")
if g_tb is not None:
    tb_dir = tempfile.mkdtemp(prefix="issue51_tb_")
    tb_path = os.path.join(tb_dir, "tb.3dm")
    f_tb = r3.File3dm()
    f_tb.Objects.Add(g_tb, None)
    f_tb.Write(tb_path, 8)
    kernel.forget_masters()
    tb_back = r3.File3dm.Read(tb_path).Objects[0].Geometry
    restored_tb, lost_tb = bridge.rehydrate_document([tb_back])
    m_tb_back = kernel.master_of(tb_back)
    check(restored_tb == 1 and lost_tb == 0 and m_tb_back is not None
          and ob.face_types(m_tb_back) == {"CYLINDER": 1, "PLANE": 2}
          and rel(ob.volume(m_tb_back), math.pi * 9.0 * 6.0) < 1e-9,
          f"ToBoundary result rebuilds exactly after save/reload ({restored_tb}/{lost_tb})")
    # Single-Undo check: removing the single added object restores the exact initial object set.
    undo_oid = ctx_tb.model.object_id_by_name("Extrusion_1")
    ctx_tb.model.remove_object(undo_oid)
    check(len(ctx_tb.model.file.Objects) == 2 and ctx_tb.geom_by_name("Extrusion_1") is None,
          "ToBoundary adds exactly one document object (one Undo step reverts it)")

print("\n-- selected closed coplanar profiles become exact regions --")
OUTER = bridge.make_circle((0, 0, 0), 10.0)
HOLE = bridge.make_circle((0, 0, 0), 4.0)
profiles = [("Outer", OUTER), ("Hole", HOLE)]
ring_volume = math.pi * (10.0 ** 2 - 4.0 ** 2) * 5.0

print("\n-- shared exact region backend --")
direct_results = commands.extrude_planar_profile_regions(
    [OUTER, HOLE], 5.0, (0.0, 0.0, 1.0), both=False, solid=True)
direct_ring = direct_results[0] if len(direct_results) == 1 else None
direct_master = kernel.master_of(direct_ring) if direct_ring is not None else None
direct_recipe = (kernel.recipe_of(direct_ring) or {}) if direct_ring is not None else {}
check(direct_master is not None
      and ob.face_types(direct_master) == {"CYLINDER": 2, "PLANE": 2}
      and ob.is_airtight(direct_master)
      and rel(ob.volume(direct_master), ring_volume) < 1e-12
      and direct_recipe.get("kind") == "prism"
      and len((direct_recipe.get("a") or {}).get("loops") or []) == 2,
      "direct shared helper: one exact airtight 4-face annular prism with two-loop recipe")

# A selected group can contain a second numerical copy of every boundary. Keeping both
# copies creates duplicate hole wires and invalid topology; equivalent loops collapse while
# genuinely offset/overlapping profiles remain separate.
near_outer = bridge.transform_geometry(
    OUTER.Duplicate(), r3.Transform.Translation(1e-8, -1e-8, 0.0))
near_hole = bridge.transform_geometry(
    HOLE.Duplicate(), r3.Transform.Translation(1e-8, -1e-8, 0.0))
deduplicated = commands.extrude_planar_profile_regions(
    [OUTER, HOLE, near_outer, near_hole], 5.0, (0.0, 0.0, 1.0),
    both=False, solid=True)
deduplicated_master = kernel.master_of(deduplicated[0]) if len(deduplicated) == 1 else None
check(deduplicated_master is not None and ob.is_airtight(deduplicated_master)
      and ob.face_types(deduplicated_master) == {"CYLINDER": 2, "PLANE": 2}
      and rel(ob.volume(deduplicated_master), ring_volume) < 1e-12,
      "near-coincident duplicate profile loops collapse to one exact airtight annular prism")
try:
    commands.extrude_planar_profile_regions(
        [OUTER], 5.0, (0.0, 0.0, 1.0), both=False, solid=True)
except ValueError as exc:
    helper_refusal = str(exc)
else:
    helper_refusal = ""
check("at least two profile curves" in helper_refusal,
      f"the shared helper explicitly raises ValueError outside its 2+ profile contract "
      f"({helper_refusal!r})")

selection_ctx = Ctx(profiles, selected=("Outer", "Hole"))
selection_cmd = commands.ExtrudeCmd()
selection_msg, selection_done = selection_cmd.begin(selection_ctx)
# MEASURED (research_preview_14 P36): the prompt is "Extrusion distance"
check(selection_cmd.steps[0][1] == commands.OBJECTS_MULTI
      and selection_cmd.args == [["Outer", "Hole"]]
      and selection_cmd.prompt.startswith("Extrusion distance") and not selection_done,
      "ExtrudeCrv consumes the WHOLE selected profile set, then asks for distance")

region_calls = []
_original_region_builder = commands.extrude_planar_profile_regions


def _record_region_builder(profile_geometries, distance, direction, both=False, solid=True):
    region_calls.append((list(profile_geometries), float(distance), tuple(direction),
                         bool(both), bool(solid)))
    return _original_region_builder(
        profile_geometries, distance, direction, both=both, solid=solid)


setattr(commands, "extrude_planar_profile_regions", _record_region_builder)
try:
    ring, ring_m, ring_msg, ring_ctx = run(
        "extrudecrv", profiles, ["5"], selected=("Outer", "Hole"))
finally:
    setattr(commands, "extrude_planar_profile_regions", _original_region_builder)
check(len(region_calls) == 1 and len(region_calls[0][0]) == 2
      and region_calls[0][1] == 5.0 and region_calls[0][2][2] > 0.99
      and region_calls[0][3:] == (False, True),
      f"ExtrudeCmd routes the multi-profile request through the shared helper once "
      f"({region_calls})")
ring_recipe = kernel.recipe_of(ring) or {}
ring_base = ring_recipe.get("a") or {}
check(len(ring_ctx.added) == 1 and ring_m is not None
      and ob.face_types(ring_m) == {"CYLINDER": 2, "PLANE": 2}
      and ob.is_airtight(ring_m) and rel(ob.volume(ring_m), ring_volume) < 1e-12,
      f"R10/r4/h5: one airtight exact master, 4 faces "
      f"{{CYLINDER:2, PLANE:2}}, volume pi(100-16)5 ({ring_msg!r})")
check(ring_recipe.get("kind") == "prism" and ring_base.get("kind") == "planar_face"
      and len(ring_base.get("loops") or []) == 2,
      f"the recipe is prism -> planar_face with two loops ({ring_recipe})")

# Save/reload is a NEW process boundary for process-local OCCT masters. The nested recipe
# must rebuild the exact annular prism, not leave the triangulated display proxy as geometry.
roundtrip_dir = tempfile.mkdtemp(prefix="round55_extrude_")
roundtrip_path = os.path.join(roundtrip_dir, "annulus.3dm")
roundtrip_file = r3.File3dm()
roundtrip_file.Objects.Add(ring, None)
check(roundtrip_file.Write(roundtrip_path, 8), "the multi-profile solid saves to .3dm")
kernel.forget_masters()
roundtrip_geom = r3.File3dm.Read(roundtrip_path).Objects[0].Geometry
restored, lost = bridge.rehydrate_document([roundtrip_geom])
roundtrip_master = kernel.master_of(roundtrip_geom)
roundtrip_recipe = kernel.recipe_of(roundtrip_geom) or {}
check(restored == 1 and lost == 0 and roundtrip_master is not None
      and ob.face_types(roundtrip_master) == {"CYLINDER": 2, "PLANE": 2}
      and ob.is_airtight(roundtrip_master)
      and rel(ob.volume(roundtrip_master), ring_volume) < 1e-12
      and roundtrip_recipe.get("kind") == "prism"
      and len((roundtrip_recipe.get("a") or {}).get("loops") or []) == 2,
      f"save/reload rebuilds the exact two-loop annular prism ({restored}/{lost})")

left = bridge.make_circle((-20, 0, 0), 3.0)
right = bridge.make_circle((20, 0, 0), 3.0)
_first, _first_m, disjoint_msg, disjoint_ctx = run(
    "extrudecrv", [("Left", left), ("Right", right)], ["5"],
    selected=("Left", "Right"))
disjoint_masters = [kernel.master_of(g_) for g_ in disjoint_ctx.added]
check(len(disjoint_masters) == 2
      and all(m_ is not None and ob.is_airtight(m_)
              and ob.face_types(m_) == {"CYLINDER": 1, "PLANE": 2}
              and rel(ob.volume(m_), math.pi * 9.0 * 5.0) < 1e-12
              for m_ in disjoint_masters),
      f"two disjoint profiles create two separate exact solids ({disjoint_msg!r})")

_deleted, _deleted_m, delete_msg, delete_ctx = run(
    "extrudecrv", [("Outer", OUTER.Duplicate()), ("Hole", HOLE.Duplicate())],
    ["DeleteInput=Yes", "5"], selected=("Outer", "Hole"))
check(delete_ctx.geom_by_name("Outer") is None and delete_ctx.geom_by_name("Hole") is None
      and len(delete_ctx.added) == 1,
      f"DeleteInput=Yes deletes EVERY selected profile after building ({delete_msg!r})")

mixed, mixed_m, mixed_msg, mixed_ctx = run(
    "extrudecrv", [("Outer", OUTER.Duplicate()),
                   ("Point", bridge.make_point((0, 0, 0)))], ["5"],
    selected=("Outer", "Point"))
check(mixed is None and mixed_m is None and not mixed_ctx.added
      and "require only curves" in (mixed_msg or ""),
      f"a mixed curve/non-curve set is explicitly refused ({mixed_msg!r})")

_open, _open_m, open_msg, open_ctx = run(
    "extrudecrv", [("Outer", OUTER.Duplicate()),
                   ("Open", bridge.make_line((20, 0, 0), (25, 0, 0)))], ["5"],
    selected=("Outer", "Open"))
open_masters = [kernel.master_of(g_) for g_ in open_ctx.added]
check(len(open_masters) == 2 and open_masters[0] is not None
      and ob.is_airtight(open_masters[0])
      and ob.face_types(open_masters[0]) == {"CYLINDER": 1, "PLANE": 2}
      and open_masters[1] is not None and not ob.is_airtight(open_masters[1]),
      f"a mixed closed/open profile set extrudes both: the circle a solid, the open "
      f"line a surface ({open_msg!r})")

noncoplanar, noncoplanar_m, noncoplanar_msg, noncoplanar_ctx = run(
    "extrudecrv", [("Outer", OUTER.Duplicate()),
                   ("Raised", bridge.make_circle((0, 0, 2), 4.0))], ["5"],
    selected=("Outer", "Raised"))
check(noncoplanar is None and noncoplanar_m is None and not noncoplanar_ctx.added
      and "not all in the same plane" in (noncoplanar_msg or ""),
      f"noncoplanar profiles are explicitly refused ({noncoplanar_msg!r})")

class _PreviewPlane:
    zaxis = (0.0, 0.0, 1.0)
    normal = (0.0, 0.0, 1.0)


preview_doc = {"Outer": OUTER, "Hole": HOLE}
preview_cmd = commands.ExtrudeCmd()
preview_cmd.args = [["Outer", "Hole"]]
preview_polys = preview.segments(
    "extrudecrv", preview_cmd.args, (10.0, 0.0, 5.0), _PreviewPlane(),
    resolve=preview_doc.get, cmd=preview_cmd)
base_loops = [poly for poly in preview_polys if len(poly) > 8
              and all(abs(p[2]) < 1e-9 for p in poly)]
top_loops = [poly for poly in preview_polys if len(poly) > 8
             and all(abs(p[2] - 5.0) < 1e-9 for p in poly)]
base_radii = sorted(round(max(math.hypot(p[0], p[1]) for p in poly), 6)
                    for poly in base_loops)
top_radii = sorted(round(max(math.hypot(p[0], p[1]) for p in poly), 6)
                   for poly in top_loops)
check(base_radii == [4.0, 10.0] and top_radii == [4.0, 10.0],
      f"multi-profile preview includes BOTH loops at the base and top "
      f"({base_radii}; {top_radii})")

print("\n-- ExtrudeCrvTapered --")
H, A = 4.0, 10.0
t = math.tan(math.radians(A))
r_top = 5 - H * t
V_CONE = math.pi * H * (25 + 5 * r_top + r_top ** 2) / 3
g, m, msg, _ = run("extrudecrvtapered", [("Prof", C5)],
                       ["Prof", f"DraftAngle={A}", f"{H}"])
check(m is not None and ob.face_types(m) == {"CONE": 1, "PLANE": 2} and ob.is_airtight(m)
      and rel(ob.volume(m), V_CONE) < 1e-12,
      f"a circle tapered 10 deg over 4: a CONE frustum, top r = 5 - 4 tan 10, volume exact "
      f"({m is not None and ob.volume(m)!r} vs {V_CONE!r}; {msg!r})")
a_top = 10 - 2 * H * t
V_PYR = H * (100 + a_top ** 2 + 10 * a_top) / 3
g, m, msg, _ = run("extrudecrvtapered", [("Prof", SQ)],
                       ["Prof", f"DraftAngle={A}", f"{H}"])
check(m is not None and ob.face_types(m) == {"PLANE": 6} and rel(ob.volume(m), V_PYR) < 1e-12,
      f"a square: a pyramid frustum (Corners=Sharp), volume exact "
      f"({m is not None and ob.volume(m)!r} vs {V_PYR!r})")
SQR = SQ.Duplicate()
SQR.Reverse()
g, m, msg, _ = run("extrudecrvtapered", [("Prof", SQR)],
                       ["Prof", f"DraftAngle={A}", f"{H}"])
check(m is not None and rel(ob.volume(m), V_PYR) < 1e-12,
      "the same square drawn the OTHER way round still tapers inward")
a_out = 10 + 2 * H * t
V_OUT = H * (100 + a_out ** 2 + 10 * a_out) / 3
g, m, msg, _ = run("extrudecrvtapered", [("Prof", SQ)],
                       ["Prof", "FlipAngle=Yes", f"DraftAngle={A}", f"{H}"])
check(m is not None and rel(ob.volume(m), V_OUT) < 1e-12,
      f"FlipAngle tapers OUTWARD: top side 10 + 2 h tan a ({m is not None and ob.volume(m)!r} vs "
      f"{V_OUT!r})")
g, m, msg, _ = run("extrudecrvtapered", [("Prof", SQ)],
                       ["Prof", "Corners=Round", f"DraftAngle={A}",
                        "FlipAngle=Yes", f"{H}"])
ft = ob.face_types(m) if m is not None else {}
check(m is not None and ob.is_airtight(m) and ft.get("PLANE") == 6
      and ft.get("REVOLUTION") == 4 and V_PYR < ob.volume(m) < V_OUT,
      f"Corners=Round (outward): 4 exact surfaces of REVOLUTION fill the corners, airtight, "
      f"smaller than the sharp one "
      f"({ft}, {m is not None and ob.volume(m)!r})")
# the DEFINING property of a round corner: at height z, a corner face's points are z tan(a)
# from the ORIGINAL square's corner (a cone about that corner's vertical line)
if m is not None:
    from OCP.BRepAdaptor import BRepAdaptor_Surface  # noqa: E402
    from OCP.GeomAbs import GeomAbs_SurfaceOfRevolution  # noqa: E402
    worst = 0.0
    for f in ob.unique_faces(m):
        ad = BRepAdaptor_Surface(f)
        if ad.GetType() != GeomAbs_SurfaceOfRevolution:
            continue
        for i in range(9):
            for j in range(9):
                p = ad.Value(ad.FirstUParameter() + (ad.LastUParameter() - ad.FirstUParameter()) * i / 8,
                             ad.FirstVParameter() + (ad.LastVParameter() - ad.FirstVParameter()) * j / 8)
                cx = 0.0 if p.X() < 5 else 10.0
                cy = 0.0 if p.Y() < 5 else 10.0
                worst = max(worst, abs(math.hypot(p.X() - cx, p.Y() - cy) - p.Z() * t))
    check(worst < 1e-9, f"...each round corner is the cone r = z tan(a) about its corner "
                        f"(max {worst:.1e})")
g, m, msg, _ = run("extrudecrvtapered", [("Prof", SQ)],
                       ["Prof", "Corners=Smooth", "DraftAngle=5", "5"])
ft_sm = ob.face_types(m) if m is not None else {}
check(m is not None and ob.is_airtight(m) and ft_sm.get("PLANE") == 6
      and ft_sm.get("BSPLINE") == 4,
      f"Corners=Smooth (10x10, h=5, draft=5): airtight solid with 6 planes + 4 NURBS blends "
      f"({ft_sm}; {msg!r})")
if m is not None:
    from OCP.BRepAdaptor import BRepAdaptor_Surface  # noqa: E402
    from OCP.BRepLProp import BRepLProp_SLProps  # noqa: E402
    from OCP.GeomAbs import GeomAbs_BSplineSurface, GeomAbs_Plane  # noqa: E402
    from OCP.gp import gp_Vec  # noqa: E402
    sm_degs = []
    max_ang = 0.0
    max_kn = 0.0
    checked_seams = 0
    for f in ob.unique_faces(m):
        ad = BRepAdaptor_Surface(f)
        if ad.GetType() != GeomAbs_BSplineSurface:
            continue
        sm_degs.append(ad.UDegree())
        for u_val in (ad.FirstUParameter(), ad.LastUParameter()):
            p_mid = ad.Value(u_val, 0.5 * (ad.FirstVParameter() + ad.LastVParameter()))
            # Match adjacent planar side face containing p_mid
            plane_n = None
            for pf in ob.unique_faces(m):
                pad = BRepAdaptor_Surface(pf)
                if pad.GetType() != GeomAbs_Plane:
                    continue
                pln = pad.Plane()
                if abs(pln.Distance(p_mid)) < 1e-5 and abs(pln.Axis().Direction().Z()) < 0.9:
                    d_p = pln.Axis().Direction()
                    plane_n = gp_Vec(d_p.X(), d_p.Y(), d_p.Z())
                    break
            if plane_n is not None:
                checked_seams += 1
                v0, v1 = ad.FirstVParameter(), ad.LastVParameter()
                for k in range(5):
                    v_val = v0 + (v1 - v0) * (k + 0.5) / 5.0
                    slp = BRepLProp_SLProps(ad, u_val, v_val, 2, 1e-9)
                    nb = gp_Vec(slp.Normal().X(), slp.Normal().Y(), slp.Normal().Z())
                    ang = math.atan2(nb.Crossed(plane_n).Magnitude(), abs(nb.Dot(plane_n)))
                    max_ang = max(max_ang, ang)
                    d1u, d2u = slp.D1U(), slp.D2U()
                    kn = abs(d2u.Dot(nb) / d1u.SquareMagnitude())
                    max_kn = max(max_kn, kn)
    check(len(sm_degs) == 4 and all(deg >= 3 for deg in sm_degs),
          f"Corners=Smooth corner faces are single NURBS of degree >= 3 ({sm_degs})")
    check(checked_seams == 8 and max_ang < 1e-6 and max_kn < 1e-4,
          f"Corners=Smooth G2 continuity across all 8 blend-to-plane seams "
          f"(seams={checked_seams}, max_ang={max_ang:.2e}, max_kn={max_kn:.2e})")
g, m, msg, _ = run("extrudecrvtapered", [("Prof", C5)], ["Prof", f"{H}"])
check(m is not None and rel(ob.volume(m), math.pi * H * (25 + 5 * (5 - H * math.tan(
    math.radians(5))) + (5 - H * math.tan(math.radians(5))) ** 2) / 3) < 1e-12,
      "the default DraftAngle is 5 deg (OURS, flagged)")

print("\n-- they boolean, and reload from their recipes --")
_g_cone, cone_m, _msg, _c = run(
    "extrudecrvtapered", [("Prof", C5)], ["Prof", f"DraftAngle={A}", f"{H}"])
drilled = bridge.boolean_occt(_g_cone, bridge.make_cylinder((0, 0, -1), 1.0, 6.0), "DIFFERENCE")
dm = kernel.master_of(drilled)
check(dm is not None and rel(ob.volume(dm), V_CONE - math.pi * H) < 1e-12
      and bridge.last_occt_decline() is None,
      "the tapered frustum minus an r1 cylinder: exact")
both_g, both_m, _m2, _c2 = run(
    "extrudecrv", [("Prof", CIRC)], ["Prof", "BothSides", "5"])
TMP = tempfile.mkdtemp(prefix="g93_")
f3 = r3.File3dm()
for x in (_g_cone, both_g):
    f3.Objects.Add(x, None)
path = os.path.join(TMP, "g93.3dm")
f3.Write(path, 8)
want = [ob.volume(kernel.master_of(x)) for x in (_g_cone, both_g)]
kernel.forget_masters()
back = [o.Geometry for o in r3.File3dm.Read(path).Objects]
restored, lost = bridge.rehydrate_document(back)
got = [ob.volume(kernel.master_of(x)) if kernel.master_of(x) is not None else None for x in back]
check(restored == 2 and lost == 0 and all(g_ is not None and abs(g_ - w) < 1e-9
                                         for g_, w in zip(got, want)),
      f"tapered and BothSides extrusions rebuild exactly ({restored}/{lost}; {got})")

print(f"\n-- ExtrudeCrvToPoint (issue #355) --")
SQ2 = r3.PolylineCurve([r3.Point3d(*p) for p in
                        [(0, 0, 0), (2, 0, 0), (2, 2, 0), (0, 2, 0), (0, 0, 0)]])
C1 = bridge.make_circle((0, 0, 0), 1.0)

g_pyr, m_pyr, msg_pyr, _ = run("extrudecrvtopoint", [("Prof", SQ2)], ["Prof", "1,1,3"])
check(m_pyr is not None and ob.face_types(m_pyr) == {"PLANE": 5}
      and ob.is_airtight(m_pyr) and rel(ob.volume(m_pyr), 4.0) < 1e-9,
      f"Square 2x2 to (1,1,3) Solid=Yes: {{PLANE:5}}, airtight, vol=4 ({msg_pyr!r})")

g_cone, m_cone, msg_cone, _ = run("extrudecrvtopoint", [("Prof", C1)], ["Prof", "0,0,2"])
ft_cone = ob.face_types(m_cone) if m_cone is not None else {}
check(m_cone is not None
      and ft_cone in ({"CONE": 1, "PLANE": 1}, {"BSPLINE": 1, "PLANE": 1})
      and ob.is_airtight(m_cone) and rel(ob.volume(m_cone), 2.0 * math.pi / 3.0) < 1e-9,
      f"Circle r=1 to (0,0,2) Solid=Yes: single curved lateral + PLANE cap, airtight, vol=2pi/3 ({ft_cone}, {msg_cone!r})")

g_open_sq, m_open_sq, msg_open_sq, _ = run("extrudecrvtopoint", [("Prof", SQ2)],
                                           ["Prof", "Solid=No", "1,1,3"])
check(m_open_sq is not None and ob.face_types(m_open_sq) == {"PLANE": 4}
      and not ob.is_airtight(m_open_sq),
      f"Square 2x2 Solid=No: 4 lateral planes, open ({msg_open_sq!r})")

OPEN_ARC = r3.Arc(r3.Point3d(1, 0, 0), r3.Point3d(0, 1, 0), r3.Point3d(-1, 0, 0)).ToNurbsCurve()
g_arc, m_arc, msg_arc, _ = run("extrudecrvtopoint", [("Prof", OPEN_ARC)], ["Prof", "0,0,2"])
ft_arc = ob.face_types(m_arc) if m_arc is not None else {}
check(m_arc is not None and not ob.is_airtight(m_arc)
      and ft_arc in ({"CONE": 1}, {"BSPLINE": 1})
      and "Solid has no effect" in (msg_arc or ""),
      f"Open arc: single open curved surface, no cap, reports Solid has no effect ({ft_arc}, {msg_arc!r})")

g_cop, m_cop, msg_cop, ctx_cop = run("extrudecrvtopoint", [("Prof", SQ2)], ["Prof", "1,1,0"])
check(g_cop is None and m_cop is None and len(ctx_cop.added) == 0
      and "plane" in (msg_cop or "").lower(),
      f"Coplanar apex (1,1,0) refused by name with no document change ({msg_cop!r})")

# Unsupported options refuse by name with no document change.
for opt_line, opt_label in (("Output=SubD", "Output=SubD"),
                            ("ToBoundary", "ToBoundary"),
                            ("SplitAtTangents=Yes", "SplitAtTangents")):
    g_u, _m_u, msg_u, ctx_u = run("extrudecrvtopoint", [("Prof", C1)], ["Prof", opt_line])
    check(g_u is None and len(ctx_u.added) == 0
          and "not implemented" in (msg_u or "").lower()
          and opt_label.split("=")[0].lower() in (msg_u or "").lower(),
          f"ExtrudeCrvToPoint {opt_label} refuses by name with no doc change ({msg_u!r})")

# DeleteInput=Yes + single Undo/Redo boundary.
_undo_mod = _load("narwhal3d.undo", "narwhal3d/undo.py")


class UndoCtx(Ctx):
    """The app's Undo bracket: one record, captured before the first change."""

    def __init__(self, named, selected=()):
        super().__init__(named, selected)
        self.undo = _undo_mod.UndoStack()

    def begin_undo(self, label):
        self.undo.begin(label)

    def end_undo(self):
        self.undo.end()

    def note_change(self, label=None):
        if self.undo.recording and not self.undo.captured:
            self.undo.capture(self.model.snapshot())

    def add_geometry(self, geom, base_name, layer_index=None):
        self.note_change(base_name)
        return super().add_geometry(geom, base_name, layer_index)


# The native ExtrudeCrv on a real document whose curves no snapshot has observed yet (#229).
for fault in (None, "owned kernel fault"):
    ctx_native = UndoCtx([("Prof", CIRC)])
    cmd_native = type(commands.COMMANDS["extrudecrv"])()
    cmd_native.begin(ctx_native)
    real_extrude = bridge.extrude_curve
    if fault:
        def _refuse(*_args, **_kwargs):
            raise ValueError(fault)
        bridge.extrude_curve = _refuse
    try:
        for line in ("Prof", "DeleteInput=Yes", "5"):
            msg_native, done_native = cmd_native.feed(line, ctx_native)
    finally:
        bridge.extrude_curve = real_extrude
    names_native = sorted(o.Attributes.Name for o in ctx_native.model.file.Objects)
    if fault:
        check(done_native and fault in msg_native and names_native == ["Prof"]
              and ctx_native.undo.undo_names() == [],
              f"a kernel refusal changes nothing and leaves no Undo record ({msg_native!r})")
        continue
    made_native = kernel.master_of(ctx_native.geom_by_name("Extrusion_1"))
    check(done_native and names_native == ["Extrusion_1"]
          and rel(ob.volume(made_native), 45.0 * math.pi) < 1e-9
          and ctx_native.undo.undo_names() == ["ExtrudeCrv"],
          f"native ExtrudeCrv publishes one exact solid in one Undo record ({msg_native!r})")
    ctx_native.undo.undo(ctx_native.model.snapshot(), restore=ctx_native.model.restore)
    check([o.Attributes.Name for o in ctx_native.model.file.Objects] == ["Prof"],
          "one Undo removes the solid and restores the curve")
    ctx_native.undo.redo(ctx_native.model.snapshot(), restore=ctx_native.model.restore)
    redone = ctx_native.geom_by_name("Extrusion_1")
    check(redone is not None and ctx_native.geom_by_name("Prof") is None
          and rel(ob.volume(kernel.master_of(redone)), 45.0 * math.pi) < 1e-9,
          "one Redo restores the exact solid")

ctx_del = Ctx([("Prof", SQ2)])
ctx_del.undo = _undo_mod.UndoStack()
ctx_del.begin_undo = lambda lbl: ctx_del.undo.begin(lbl)
ctx_del.end_undo = lambda: ctx_del.undo.end()


def _del_note_change(lbl=None):
    if ctx_del.undo.recording and not ctx_del.undo.captured:
        ctx_del.undo.capture(ctx_del.model.snapshot())


ctx_del.note_change = _del_note_change
_orig_add = ctx_del.add_geometry


def _del_add(geom, base_name, layer_index=None):
    ctx_del.note_change(base_name)
    return _orig_add(geom, base_name, layer_index)


ctx_del.add_geometry = _del_add
cmd_del = type(commands.COMMANDS["extrudecrvtopoint"])()
cmd_del.begin(ctx_del)
for _ln in ("Prof", "DeleteInput=Yes", "1,1,3"):
    cmd_del.feed(_ln, ctx_del)
check(ctx_del.geom_by_name("Prof") is None and len(ctx_del.added) == 1,
      "DeleteInput=Yes removes source profile and adds extruded result")
_undone = ctx_del.undo.undo(ctx_del.model.snapshot(), restore=ctx_del.model.restore)
check(_undone is not None and ctx_del.geom_by_name("Prof") is not None
      and ctx_del.geom_by_name("Extrusion_1") is None,
      "One Undo restores source profile and removes extruded result")
_redone = ctx_del.undo.redo(ctx_del.model.snapshot(), restore=ctx_del.model.restore)
check(_redone is not None and ctx_del.geom_by_name("Prof") is None
      and ctx_del.geom_by_name("Extrusion_1") is not None,
      "Redo reapplies DeleteInput=Yes and extruded result")

# Save/reload + analytic BooleanDifference with a box.
if g_cone is not None:
    p_dir = tempfile.mkdtemp(prefix="issue355_etp_")
    p_path = os.path.join(p_dir, "etp.3dm")
    f_etp = r3.File3dm()
    f_etp.Objects.Add(g_cone, None)
    f_etp.Write(p_path, 8)
    kernel.forget_masters()
    g_cone_back = r3.File3dm.Read(p_path).Objects[0].Geometry
    restored_etp, lost_etp = bridge.rehydrate_document([g_cone_back])
    m_cone_back = kernel.master_of(g_cone_back)
    ft_cone_back = ob.face_types(m_cone_back) if m_cone_back is not None else {}
    rec_back = kernel.recipe_of(g_cone_back) or {}
    check(restored_etp == 1 and lost_etp == 0 and m_cone_back is not None
          and rec_back.get("kind") == "extrude_to_point"
          and ft_cone_back in ({"CONE": 1, "PLANE": 1}, {"BSPLINE": 1, "PLANE": 1})
          and rel(ob.volume(m_cone_back), 2.0 * math.pi / 3.0) < 1e-9,
          f"ExtrudeCrvToPoint save/reload preserves master, recipe, and exact volume ({ft_cone_back}, {restored_etp}/{lost_etp})")
    # make_box with no plane ignores the corners' z (the base sits on z=0), so the
    # z=1..3 box that encloses the apex is built at z=0..2 and moved up exactly.
    cut_box = bridge.transform_geometry(bridge.make_box((-2, -2, 0), (2, 2, 0), 2.0),
                                        r3.Transform.Translation(0, 0, 1))
    frustum = bridge.boolean_occt(g_cone_back, cut_box, "DIFFERENCE")
    m_frust = kernel.master_of(frustum)
    ft_frust = ob.face_types(m_frust) if m_frust is not None else {}
    check(m_frust is not None and bridge.last_occt_decline() is None
          and ft_frust in ({"CONE": 1, "PLANE": 2}, {"BSPLINE": 1, "PLANE": 2})
          and rel(ob.volume(m_frust), 7.0 * math.pi / 12.0) < 1e-9,
          f"Reloaded ExtrudeCrvToPoint cone minus box stays exact ({ft_frust})")

print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    for f_ in failures:
        print("FAIL:", f_)
    sys.exit(1)
print("EXTRUDECRV OPTIONS + EXTRUDECRVTAPERED + EXTRUDECRVTOPOINT PASSED")
