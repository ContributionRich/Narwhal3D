"""Boolean geometry and display-mesh regression tests.

The checks bound tessellation density, preserve solid extents and curved surfaces,
and verify smooth joins without softening hard edges. Runs inside Blender.
"""
import importlib.util
import math
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
sys.path.insert(0, os.path.join(ROOT, "narwhal3d"))

import bpy  # noqa: E402  (clean scene so repeated runs don't accrete objects)
import rhino3dm as r3  # noqa: E402

# Loaded as package members: bridge and analysis reach the kernel through relative
# imports, which a top-level module cannot make.
_pkg = types.ModuleType("narwhal3d")
_pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
_pkg.__package__ = "narwhal3d"
sys.modules.setdefault("narwhal3d", _pkg)


def _load_member(name):
    spec = importlib.util.spec_from_file_location(
        "narwhal3d." + name, os.path.join(ROOT, "narwhal3d", name + ".py"))
    module = importlib.util.module_from_spec(spec)
    sys.modules["narwhal3d." + name] = module
    spec.loader.exec_module(module)
    return module


bridge = _load_member("bridge")


def as_bmesh(spec, via=None):
    """The mesh the runtime publishes for a recorded display mesh, read back as a BMesh
    (the Python BMesh display builder was retired, docs/NATIVE_SCENE_PUBLICATION.md)."""
    import bmesh
    import bpy
    me = (via or bridge).publish_display_mesh("display probe", spec)
    bm = bmesh.new()
    bm.from_mesh(me)
    bpy.data.meshes.remove(me)
    return bm


analysis = _load_member("analysis")

failures = []
checks = 0


def check(cond, msg):
    global checks
    checks += 1
    if not cond:
        failures.append(msg)


def extent(brep):
    bb = brep.GetBoundingBox()
    return (round(bb.Max.X - bb.Min.X, 3), round(bb.Max.Y - bb.Min.Y, 3),
            round(bb.Max.Z - bb.Min.Z, 3))


box_a = bridge.make_box((0, 0, 0), (2, 2, 0), 2.0)   # (0,0,0)-(2,2,2)
box_b = bridge.make_box((1, 1, 0), (3, 3, 0), 2.0)   # (1,1,0)-(3,3,2)

# --- 1. two boxes UNION: tens of faces, not thousands. ----------------------
# A BOUND, not an equality: the EXACT solver's own triangulation of the merged
# shell is not something we specify, so we assert "small" (the bug was 19 456) and
# pin the SHAPE separately below.
u = bridge.boolean_brep(box_a, box_b, "UNION")
check(len(u.Faces) < 100,
      f"UNION has {len(u.Faces)} faces; the adaptive mesh should give tens, not "
      f"thousands (the bug was 19456)")
# --- 2. the SHAPE is unchanged by the optimisation (the regression gate). ----
check(u.IsSolid is True, f"UNION must stay a closed solid, got IsSolid={u.IsSolid}")
check(extent(u) == (3.0, 3.0, 2.0), f"UNION bbox changed: {extent(u)} != (3,3,2)")
print(f"union: {len(u.Faces)} faces, solid={u.IsSolid}, bbox={extent(u)}")

# --- 3. DIFFERENCE: also small, correct shape. ------------------------------
d = bridge.boolean_brep(box_a, box_b, "DIFFERENCE")
check(len(d.Faces) < 100, f"DIFFERENCE has {len(d.Faces)} faces; want tens")
check(d.IsSolid is True and extent(d) == (2.0, 2.0, 2.0),
      f"DIFFERENCE shape wrong: solid={d.IsSolid} bbox={extent(d)}")
print(f"difference: {len(d.Faces)} faces, bbox={extent(d)}")

# --- 4. INTERSECT: the overlap region. --------------------------------------
x = bridge.boolean_brep(box_a, box_b, "INTERSECT")
check(x.IsSolid is True and extent(x) == (1.0, 1.0, 2.0),
      f"INTERSECT shape wrong: solid={x.IsSolid} bbox={extent(x)}")
print(f"intersect: {len(x.Faces)} faces, bbox={extent(x)}")

# --- 5. a CURVED operand must stay ROUND (collapsing planar faces must not
#        collapse curved ones). Sphere minus a half-space box -> hemisphere. ---
sph = bridge.make_sphere((0, 0, 0), 5.0)
halfspace = bridge.make_box((-10, -10, 0), (10, 10, 0), 10.0)   # keeps z <= 0 half
hemi = bridge.boolean_brep(sph, halfspace, "DIFFERENCE")
check(hemi.IsSolid is True, f"sphere-box must be a closed solid, got {hemi.IsSolid}")
# The public build may represent an OCCT result as a faceted display proxy when the
# optional exact .3dm writer is absent. Curvature therefore belongs to the analytic
# master, never to the proxy's triangles.
kernel = bridge._kernel()
occt = bridge._occt()
hemi_master = kernel.master_of(hemi) if kernel is not None else None
hemi_types = occt.face_types(hemi_master) if occt is not None and hemi_master is not None else {}
hemi_bounds = occt.tight_bbox(hemi_master) if occt is not None and hemi_master is not None else None
check(hemi_master is not None and hemi_types.get("SPHERE") == 1
      and hemi_types.get("PLANE") == 1 and occt.is_airtight(hemi_master),
      f"sphere-box analytic master lost its curved sphere face: {hemi_types}")
check(hemi_bounds is not None
      and all(abs(a - b) < 1e-5 for a, b in zip(
          (*hemi_bounds[0], *hemi_bounds[1]), (-5.0, -5.0, -5.0, 5.0, 5.0, 0.0))),
      f"sphere-box analytic bounds changed: {hemi_bounds}")
print(f"curved: sphere-box master faces={hemi_types}, bounds={hemi_bounds}")

# --- 6. a planar-faced solid booleaned with a CURVED one works. The cylinder
#        pokes cleanly through (base at z=-1, top at z=3) -- a cylinder whose base
#        is COPLANAR with the box bottom is a boolean degeneracy both the old and
#        the new mesh route fail, which is a separate, inherent mesh-boolean limit.
cyl = bridge.make_cylinder((1, 1, -1), 1.0, 4.0)
bc = bridge.boolean_brep(box_a, cyl, "UNION")
check(bc is not None and bc.IsSolid is True,
      f"box + cylinder union must be a solid, got {bc}")
print(f"mixed: box+cylinder union faces={len(bc.Faces)}, solid={bc.IsSolid}")

# --- 6b. EXACT OR REFUSED. The Blender mesh-solver fallback was REMOVED, not ported:
#         an operand with no exact master and no recipe used to come back as a faceted
#         MESH_DERIVED "solid" (an untracked sphere UNION cylinder was 4460 planar faces),
#         and a kernel-declined operand (an open revolved surface) as a 366-face proxy with
#         IsSolid=False. Both must now raise a typed, named refusal and change nothing.
_kern = bridge._kernel()
box9 = bridge.make_box((0, 0, 0), (4, 4, 0), 4.0)
cyl9 = bridge.make_cylinder((2, 2, 0), 1.5, 6.0)
u9 = bridge.boolean_brep(box9.Duplicate(), cyl9.Duplicate(), "UNION")
m9 = _kern.master_of(u9)
# MEASURED: the shared bottom plane merges (boolean_brep unifies same-domain faces), so
# the single-result route is 8 faces; the command route (boolean_breps) keeps the builder's
# exact topology, 9 faces {PLANE:8, CYLINDER:1}. Volume is the closed form either way.
want9 = 64.0 + math.pi * 1.5 ** 2 * 2.0
check(m9 is not None and occt.face_types(m9) == {"PLANE": 7, "CYLINDER": 1}
      and occt.is_airtight(m9) and abs(occt.volume(m9) - want9) < 1e-9,
      f"box UNION cylinder must stay analytic {{PLANE:7, CYLINDER:1}}, airtight, volume "
      f"{want9:.9f}: {occt.face_types(m9) if m9 is not None else None}")
check(_kern.recipe_of(u9).get("kind") == "boolean",
      f"and it records its boolean recipe tree: {_kern.recipe_of(u9)}")
p9 = bridge.boolean_breps([box9.Duplicate()], cyl9.Duplicate(), "UNION")
pm9 = _kern.master_of(p9[0]) if len(p9) == 1 else None
check(pm9 is not None and occt.face_count(pm9) == 9
      and occt.face_types(pm9) == {"PLANE": 8, "CYLINDER": 1}
      and occt.is_airtight(pm9) and abs(occt.volume(pm9) - want9) < 1e-9,
      f"the command route's box UNION cylinder is 9 faces {{PLANE:8, CYLINDER:1}}, "
      f"airtight: {occt.face_types(pm9) if pm9 is not None else p9}")

untracked = r3.Brep.CreateFromSphere(r3.Sphere(r3.Point3d(2, 2, 2), 1.2))
check(_kern.master_of(untracked) is None and not _kern.recipe_of(untracked),
      "fixture: a bare rhino3dm brep has neither a master nor a recipe")
for label, args in (("A", (untracked, cyl9.Duplicate())),
                    ("B", (box9.Duplicate(), untracked))):
    n_obj, n_mesh = len(bpy.data.objects), len(bpy.data.meshes)
    got, err = None, None
    try:
        got = bridge.boolean_brep(*args, "UNION")
    except bridge.ExactBooleanRefused as e:
        err = str(e)
    check(got is None and err is not None,
          f"operand {label} without master/recipe must be REFUSED, not faceted: "
          f"got {type(got).__name__} with "
          f"{len(got.Faces) if got is not None else 0} faces "
          f"({_kern.representation_of(got) if got is not None else '-'})")
    check(err is not None and err.startswith("exact boolean refused:")
          and f"operand {label} has no exact master or recipe" in err,
          f"the refusal names operand {label} and why: {err!r}")
    check(bridge.last_occt_decline() == f"operand {label} has no exact master or recipe",
          f"last_occt_decline carries the same reason: {bridge.last_occt_decline()!r}")
    check((len(bpy.data.objects), len(bpy.data.meshes)) == (n_obj, n_mesh),
          "a refused boolean leaves no scene objects or meshes behind")
check(issubclass(bridge.ExactBooleanRefused, RuntimeError),
      "the refusal is a RuntimeError, which every command boolean path reports")

# A kernel decline (operand HAS a recipe, but the open revolved surface is not a solid)
# surfaces the kernel's own reason instead of quietly meshing.
open_rev = bridge.make_revolve(bridge.make_line((1.5, 0, 0), (1.5, 0, 2)), (0, 0, 0), (0, 0, 1))
rev_err = None
try:
    bridge.boolean_brep(open_rev, cyl9.Duplicate(), "UNION")
except bridge.ExactBooleanRefused as e:
    rev_err = str(e)
check(rev_err is not None and "KernelError" in rev_err
      and bridge.last_occt_decline() in rev_err,
      f"a kernel decline is refused with the kernel's reason: {rev_err!r}")
print(f"exact-or-refused: box+cyl {occt.face_types(m9) if m9 is not None else None}; "
      f"refusals: {err!r}; {rev_err!r}")

# --- 7. operation names: the three valid ones work; a wrong one refuses by name.
raised = False
msg = ""
try:
    bridge.boolean_brep(box_a, box_b, "INTERSECTION")   # the classic wrong guess
except ValueError as e:
    raised = True
    msg = str(e)
check(raised and "INTERSECT" in msg,
      f"a bad operation must raise ValueError naming the valid set (raised={raised}, "
      f"msg={msg!r})")

# --- 8. Rust NURBS quadrature measures untrimmed breps (box, sphere) without a Python
#        grid density heuristic. A boolean result is measured on its exact master (as
#        the Volume command does); its proxy now carries real trimmed faces, which the
#        quadrature must refuse by name rather than measure the untrimmed surfaces.
check(abs(analysis.solid_volume(box_a) - 8.0) < 1e-9,
      f"a box volume should be 8, got {analysis.solid_volume(box_a)}")
# (0,0,0)-(2,2,2) UNION (1,1,0)-(3,3,2): 8 + 8 - 1*1*2 overlap = 14, exactly (all planar).
_u_mass = analysis.exact_mass(u)
check(_u_mass is not None and abs(_u_mass["volume"] - 14.0) < 1e-9,
      f"box UNION exact volume should be 14, got {_u_mass}")
if any(not bool(f.DuplicateFace(False).IsSurface) for f in u.Faces):
    try:
        analysis.solid_volume(u)
        _trim_refused = False
    except analysis.TrimmedFaceError:
        _trim_refused = True
    check(_trim_refused, "quadrature over a trimmed proxy must refuse, not measure")
sph_r = 5.0                                           # make_sphere((0, 0, 0), 5.0) above
check(abs(analysis.surface_area(sph) - 4.0 * math.pi * sph_r * sph_r) / (4.0 * math.pi * sph_r * sph_r) < 1e-10,
      f"sphere area matches 4*pi*r^2 within 1e-10, got {analysis.surface_area(sph)}")

# --- 9. A mesh-derived display must shade smooth where it is smooth and remain hard
#        where it creases. Weld smooth faces and re-split only sharp edges.
import bmesh  # noqa: E402


def _vf(bm):
    return len(bm.verts), len(bm.faces)


# (a) Two overlapping cylinders. The display mesh must
#     SHARE vertices across faces (welded), so smooth shading can average normals.
cyl_a = bridge.make_cylinder((0, 0, 0), 3.0, 4.0)
cyl_b = bridge.make_cylinder((3, 0, 0), 3.0, 4.0)
cu = bridge.boolean_brep(cyl_a, cyl_b, "UNION")
cbm = as_bmesh(bridge.geometry_to_bmesh(cu))
cv, cf = _vf(cbm)
# DIAGNOSIS recorded in the suite (the gate asks for the vertex-vs-face count): an
# UNWELDED mesh has ~4 verts/face (lone quads), a welded one well under 1.
check(cf > 64, f"cylinder union should be mesh-derived (got {cf} faces)")
check(cv / cf < 1.5,
      f"cylinder union display mesh is {cv}/{cf} = {cv / cf:.2f} verts/face; an "
      f"unwelded mesh is ~4.0 -- faces are not sharing vertices, so smooth shading "
      f"cannot average normals")
print(f"cylinder union DISPLAY: {cv} verts / {cf} faces = {cv / cf:.2f} per face "
      f"(welded; was ~4.0)")
# The geometry is unchanged; this is a shading-only operation.
_cbb = cu.GetBoundingBox()
check(cu.IsSolid is True,
      "welding the display mesh must not change the brep (still a solid)")

# (b) HARD edges survive: a box built as isolated per-face quads (as brep_to_bmesh
#     makes a mesh-derived brep) must NOT be welded smooth across its 90 deg edges.
#     After _weld_shading every sharp edge is re-split, so the six faces stay
#     isolated (24 verts) -- a box does not get rounded corners.
def iso_box_bmesh():
    bm = bridge._new_bmesh()
    c = [(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0),
         (0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1)]
    quads = [(0, 1, 2, 3), (7, 6, 5, 4), (0, 4, 5, 1),
             (1, 5, 6, 2), (2, 6, 7, 3), (3, 7, 4, 0)]
    for q in quads:
        bm.faces.new([bm.verts.new(c[i]) for i in q])
    return bm


bx = as_bmesh(iso_box_bmesh())
check(len(bx.verts) == 24, f"iso box fixture should start at 24 verts, got {len(bx.verts)}")
bx.free()
bx = iso_box_bmesh()
bridge._weld_shading(bx)
bx = as_bmesh(bx)
check(len(bx.verts) == 24,
      f"a box's 90-degree edges were welded smooth ({len(bx.verts)} verts, not 24) -- "
      f"hard edges would render rounded")
bx.free()
print("hard edges: box stays 24 verts (every 90-degree edge re-split)")

# (c) SMOOTH joins weld: two quads meeting at a shallow 10 deg fold, built as isolated
#     islands (8 verts), must weld to 6 -- the shared edge is below the sharp
#     threshold, so smooth shading averages across it.
def roof_bmesh(fold_deg):
    bm = bridge._new_bmesh()
    a = math.radians(fold_deg)
    q1 = [(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0)]
    q2 = [(0, 1, 0), (1, 1, 0),
          (1, 1 + math.cos(a), math.sin(a)), (0, 1 + math.cos(a), math.sin(a))]
    for q in (q1, q2):
        bm.faces.new([bm.verts.new(p) for p in q])
    return bm


rf = as_bmesh(roof_bmesh(10.0))
check(len(rf.verts) == 8, f"roof fixture should start at 8 verts, got {len(rf.verts)}")
rf.free()
rf = roof_bmesh(10.0)
bridge._weld_shading(rf)
rf = as_bmesh(rf)
check(len(rf.verts) == 6,
      f"a shallow (10 deg) join was not welded ({len(rf.verts)} verts, not 6) -- "
      f"a smooth surface would still render faceted")
rf.free()
print("smooth joins: 10-degree fold welds 8 verts -> 6")

# --- report ------------------------------------------------------------------
print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    for f in failures:
        print("FAIL:", f)
    sys.exit(1)
print("BOOLEAN TESTS PASSED")
