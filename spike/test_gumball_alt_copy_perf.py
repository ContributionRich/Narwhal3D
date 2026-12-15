"""Gumball Alt-copy drag: the copy reuses its source's display mesh, and frames stay cheap.

Owner report: "holding alt and dragging a solid with the gumball arrow to copy it is very
slow. both the copy and dragging it."  MEASURED on a scratch scene (headless, 80-face
filleted solid with 18 drilled holes):

* the copy re-meshed the exact shape it duplicated -- BRepMesh plus the Python weld
  cost ~1.0 s of a 1.3 s copy. A rigidly moved master now carries its source's display
  mesh (`bridge._carry_display_tessellation`), applied lazily; the master itself is
  still OCCT's exact transform.
* every frame after copy mode switched on applied the move EXACTLY (OCCT transform,
  master serialisation, Undo capture) instead of deferring it to release like a plain
  drag. Copy mode now defers too: one exact transform at release.

Runs under Blender (the production drag functions, display publication and Undo):
  tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
      --python spike/test_gumball_alt_copy_perf.py
The assertions are call counts and exact-geometry comparisons, not wall-clock budgets.
Python is required: it drives Blender/SDK objects; no geometry is computed here.
"""
import math
import os
import sys
import tempfile

import bpy
import numpy as np
import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

from narwhal3d import bridge, commands, gumball, kernel, ui  # noqa: E402
from narwhal3d.kernel import occt_backend as occt  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402
from narwhal3d.state import app_state  # noqa: E402

failures = []


def check(ok, label, detail=""):
    print(("  ok   " if ok else "  FAIL ") + label + ("" if ok else f" ({detail})"))
    if not ok:
        failures.append(label)


def reset():
    for ob in list(bpy.data.objects):
        bpy.data.objects.remove(ob, do_unlink=True)
    app_state.set_model(NarwhalModel())
    ui.invalidate_snap_cache()
    return app_state.ctx


def drilled_fillet():
    """A filleted box with two drilled holes: planes, cylinders, tori and spheres."""
    solid = bridge.make_box((0.0, 0.0, 0.0), (30.0, 20.0, 0.0), 10.0)
    for x in (8.0, 22.0):
        solid = bridge.boolean_brep(
            solid, bridge.make_cylinder((x, 10.0, -1.0), 3.0, 12.0), "DIFFERENCE")
    return bridge.bevel_edges_occt(solid, 0.5)


def world_verts(name):
    ob = bpy.data.objects[name]
    co = np.empty(len(ob.data.vertices) * 3)
    ob.data.vertices.foreach_get("co", co)
    co = co.reshape(-1, 3)
    m = np.array(ob.matrix_world)
    return co @ m[:3, :3].T + m[:3, 3]


def centroid(geom):
    return occt.mass_properties(kernel.master_of(geom), True)["volume_centroid"]


def vertex_normals(name):
    ob = bpy.data.objects[name]
    nrm = np.empty(len(ob.data.vertices) * 3, dtype=np.float32)
    ob.data.vertex_normals.foreach_get("vector", nrm)
    return nrm.reshape(-1, 3)


def same_display(a, b, shift=(0.0, 0.0, 0.0)):
    if a.shape != b.shape:
        return False
    key = lambda v: np.lexsort(np.round(v, 6).T[::-1])  # noqa: E731
    a2 = a[key(a)] + np.array(shift)
    b2 = b[key(b)]
    return bool(np.abs(a2 - b2).max() < 1e-4)


class Counter:
    def __init__(self, owner, attr):
        self.owner, self.attr, self.calls = owner, attr, 0
        self.real = getattr(owner, attr)

    def __enter__(self):
        def counted(*a, **k):
            self.calls += 1
            return self.real(*a, **k)
        setattr(self.owner, self.attr, counted)
        return self

    def __exit__(self, *exc):
        setattr(self.owner, self.attr, self.real)


def drag_state(name, origin):
    return {"kind": gumball.MOVE, "mode": gumball.MOVE, "axis": 0, "key": "m0",
            "label": "Move", "origin": origin, "plane": None, "size": 10.0,
            "pane": None, "mouse0": (0, 0), "total": 0.0, "exclude": (name,),
            "brep_part": None, "extrude": None, "brep_vec": (0.0, 0.0, 0.0),
            "brep_geom": None, "axis_dir": (1.0, 0.0, 0.0), "last": 0.0,
            "widget_shift": gumball.ZERO_OFFSET}


print("-- Alt tapped mid-drag: the copy reuses the source's mesh, frames defer --")
ctx = reset()
src = ctx.add_geometry(drilled_fillet(), "Solid")[1]
other = ctx.add_geometry(bridge.make_cylinder((60.0, 0.0, 0.0), 4.0, 8.0), "Cylinder")[1]
src_geom = ctx.geom_by_name(src)
want_types = occt.face_types(kernel.master_of(src_geom))
want_vol = occt.volume(kernel.master_of(src_geom))
c0 = centroid(src_geom)
verts0 = world_verts(src)
src_mesh_counts = (len(bpy.data.objects[src].data.vertices),
                   len(bpy.data.objects[src].data.edges),
                   len(bpy.data.objects[src].data.polygons))
src_normals0 = vertex_normals(src)
src_bw = getattr(bpy.data.objects[src].data, "narwhal_boundary_wires", None)
check(want_types.get("TORUS", 0) > 0 and want_types.get("CYLINDER", 0) > 0,
      "fixture is an exact filleted, drilled solid", want_types)
check(bridge.can_clone_display_object(),
      "the runtime exports nh_scene_mesh_clone (mandatory for this suite)")
ctx.select_by_names([src])
ctx.undo.clear()
before = {o.Attributes.Name for o in ctx.model.file.Objects}

st = drag_state(src, (15.0, 10.0, 5.0))
ui._gumball_drag = st
ctx.begin_undo("Gumball Move")
with Counter(commands, "apply_transform") as applied, \
        Counter(bridge, "clone_display_object") as cloned, \
        Counter(bridge, "publish_display_spec") as published:
    for _ in range(7):                           # drag 7 before Alt is tapped
        st["total"] += 1.0
        ui._gumball_apply(bridge.translation_xform((1.0, 0.0, 0.0)))
    check(applied.calls == 0, "a plain drag defers every frame", applied.calls)
    with Counter(bridge, "display_tessellation") as meshed:
        message = ui._gumball_toggle_copy()
    check(message and "left 1 copy" in message, "Alt leaves one copy behind", message)
    check(meshed.calls == 0,
          "the copy is drawn from its source's display mesh, not re-meshed", meshed.calls)
    check(applied.calls == 1, "the tap flushes the drag so far once", applied.calls)
    check(cloned.calls == 1 and published.calls == 0,
          "the copy publishes once via nh_scene_mesh_clone, not BMesh rebuild",
          (cloned.calls, published.calls))
    for _ in range(12):                          # keep dragging in copy mode
        st["total"] += 1.0
        ui._gumball_apply(bridge.translation_xform((1.0, 0.0, 0.0)))
    check(applied.calls == 1,
          "copy-mode frames defer: no exact transform per mouse event", applied.calls)
    check(cloned.calls == 1 and published.calls == 0,
          "no per-frame display publication while dragging in copy mode",
          (cloned.calls, published.calls))
    line = ui._gumball_end()
    check(applied.calls == 2, "release applies the rest exactly once", applied.calls)
check(line == "Gumball: moved 19 along x", "the drag reports its total", line)

copies = {o.Attributes.Name for o in ctx.model.file.Objects} - before
check(len(copies) == 1, "exactly one copy in the document", copies)
copy = next(iter(copies), None)
cg = ctx.geom_by_name(copy) if copy else None
cm = kernel.master_of(cg) if cg is not None else None
check(cm is not None and occt.face_types(cm) == want_types and occt.is_airtight(cm)
      and abs(occt.volume(cm) - want_vol) < 1e-9,
      "the copy is the same exact airtight solid", occt.face_types(cm) if cm else None)
check(cg is not None and kernel.recipe_of(cg) is not None
      and kernel.honesty_problem(cg) is None, "the copy keeps a recipe and is honest")
check(cm is not None and math.dist(centroid(cg), c0) < 1e-9,
      "the copy's master stays where the drag started", centroid(cg) if cm else None)
check(math.dist(centroid(ctx.geom_by_name(src)), (c0[0] + 19.0, c0[1], c0[2])) < 1e-9,
      "the original's master moved 19 along x", centroid(ctx.geom_by_name(src)))
check(copy is not None and same_display(verts0, world_verts(copy)),
      "the copy's display mesh is the source's, at the start position (7 out, 7 back)")
if copy is not None:
    copy_ob = bpy.data.objects[copy]
    copy_counts = (len(copy_ob.data.vertices), len(copy_ob.data.edges),
                   len(copy_ob.data.polygons))
    check(copy_counts == src_mesh_counts,
          "the copy has identical vertex, edge and triangle counts",
          (copy_counts, src_mesh_counts))
    nrm_diff = float(np.abs(vertex_normals(copy) - src_normals0).max())
    check(nrm_diff <= 1e-6,
          "the copy preserves smooth-shading normals within 1e-6", nrm_diff)
    if src_bw is not None:
        check(getattr(copy_ob.data, "narwhal_boundary_wires", None) == src_bw,
              "the copy preserves narwhal_boundary_wires edge overlay")
check(same_display(verts0, world_verts(src), (19.0, 0.0, 0.0)),
      "the original's display follows its master")
check(ctx.undo.undo_names() == ["Gumball Move"], "one Undo step", ctx.undo.undo_names())

print("\n-- the copy survives save and reload exactly --")
if cg is not None:
    path = os.path.join(tempfile.mkdtemp(prefix="nw-altcopy-"), "copy.3dm")
    f = r3.File3dm()
    f.Objects.AddBrep(cg)
    f.Write(path, 8)
    geoms = [o.Geometry for o in r3.File3dm.Read(path).Objects]
    live_geoms = [obj.Geometry for obj in ctx.model.file.Objects]
    live_entries = [kernel.master_store_entry(geom) for geom in live_geoms]
    check(kernel.master_store_entry(ctx.geom_by_name(src)) is not None
          and kernel.master_store_entry(cg) is not None,
          "source and copy exact entries exist before the cold reload probe")
    with kernel.master_rollback() as masters:
        try:
            kernel.forget_masters()
            check(kernel.master_of(src_geom) is None, "reload probe genuinely starts cold")
            restored, lost = bridge.rehydrate_document(geoms)
            back = kernel.master_of(geoms[0])
            check(restored == 1 and lost == 0 and back is not None
                  and occt.face_types(back) == want_types and abs(occt.volume(back) - want_vol) < 1e-9
                  and math.dist(occt.mass_properties(back, True)["volume_centroid"], c0) < 1e-9,
                  "reloaded copy rebuilds the same faces, volume and position",
                  (restored, lost, occt.face_types(back) if back else None))
        finally:
            masters.restore()
    check([kernel.master_store_entry(geom) for geom in live_geoms] == live_entries,
          "cold reload restores every live exact master entry before Undo")

print("\n-- one Undo removes the copy and puts the original back --")
ctx = app_state.ctx
ctx.undo_last()
names_now = {o.Attributes.Name for o in ctx.model.file.Objects}
check(names_now == before, "Undo removes the copy", names_now ^ before)

print("\n-- a refused native clone refuses the copy and rolls everything back --")
ctx = app_state.ctx
bound = bridge._native_mesh_clone()
_saved_clone = bridge._NATIVE_MESH_CLONE
model_names0 = {o.Attributes.Name for o in ctx.model.file.Objects}
blender_objects0 = {o.name for o in bpy.data.objects}
blender_meshes0 = {m.name for m in bpy.data.meshes}
undo0 = list(ctx.undo.undo_names())
counters0 = dict(ctx.counters)
refusal = None
try:
    _fn, MeshClone, Result = bound
    # Any nonzero status is a native refusal of nh_scene_mesh_clone.
    bridge._NATIVE_MESH_CLONE = (lambda request, result: 7, MeshClone, Result)
    try:
        commands._duplicate_with_transform(
            ctx, src, bridge.translation_xform((0.0, 30.0, 0.0)), "Copy")
    except bridge.NativeScenePublishRefused as exc:
        refusal = exc
finally:
    bridge._NATIVE_MESH_CLONE = _saved_clone
check(refusal is not None and "refused" in str(refusal),
      "a refused native clone is reported by name", repr(refusal))
check({o.Attributes.Name for o in ctx.model.file.Objects} == model_names0,
      "no model object is left behind",
      {o.Attributes.Name for o in ctx.model.file.Objects} ^ model_names0)
check({o.name for o in bpy.data.objects} == blender_objects0,
      "no Blender object is left behind", {o.name for o in bpy.data.objects} ^ blender_objects0)
check({m.name for m in bpy.data.meshes} == blender_meshes0,
      "no Blender mesh is left behind", {m.name for m in bpy.data.meshes} ^ blender_meshes0)
check(list(ctx.undo.undo_names()) == undo0, "the Undo stack is unchanged",
      (ctx.undo.undo_names(), undo0))
check(dict(ctx.counters) == counters0, "the copy's name is not consumed",
      (ctx.counters, counters0))

print("\n-- a refused second copy rolls the whole copy set back --")
ctx = app_state.ctx
second = ctx.add_geometry(drilled_fillet(), "Solid")[1]
_fn, MeshClone, Result = bridge._native_mesh_clone()
_saved_clone = bridge._NATIVE_MESH_CLONE
model_names0 = {o.Attributes.Name for o in ctx.model.file.Objects}
blender_objects0 = {o.name for o in bpy.data.objects}
blender_meshes0 = {m.name for m in bpy.data.meshes}
undo0 = list(ctx.undo.undo_names())
counters0 = dict(ctx.counters)
clone_calls = []


def _first_clone_then_refuse(request, result):
    clone_calls.append(1)
    return _fn(request, result) if len(clone_calls) == 1 else 7


refusal = None
try:
    bridge._NATIVE_MESH_CLONE = (_first_clone_then_refuse, MeshClone, Result)
    try:
        commands._copy_set(ctx, [src, second],
                           lambda _nm: bridge.translation_xform((0.0, 40.0, 0.0)), "Copy")
    except bridge.NativeScenePublishRefused as exc:
        refusal = exc
finally:
    bridge._NATIVE_MESH_CLONE = _saved_clone
check(len(clone_calls) == 2, "the first copy cloned and the second was refused", clone_calls)
check(refusal is not None and "refused" in str(refusal),
      "the refused second copy is reported by name", repr(refusal))
check({o.Attributes.Name for o in ctx.model.file.Objects} == model_names0,
      "the first copy is rolled back from the model too",
      {o.Attributes.Name for o in ctx.model.file.Objects} ^ model_names0)
check({o.name for o in bpy.data.objects} == blender_objects0,
      "no Blender object of the set is left behind",
      {o.name for o in bpy.data.objects} ^ blender_objects0)
check({m.name for m in bpy.data.meshes} == blender_meshes0,
      "no Blender mesh of the set is left behind",
      {m.name for m in bpy.data.meshes} ^ blender_meshes0)
check(list(ctx.undo.undo_names()) == undo0, "the refused set leaves no Undo step",
      (ctx.undo.undo_names(), undo0))
check(dict(ctx.counters) == counters0, "no copy name of the set is consumed",
      (ctx.counters, counters0))

print("\n-- the carried display mesh: rigid motions only, composed correctly --")
ctx = reset()
name = ctx.add_geometry(drilled_fillet(), "Solid")[1]
g = ctx.geom_by_name(name)
base = np.asarray(bridge._master_tessellation(kernel.master_of(g))[0])
rot = r3.Transform.Rotation(math.radians(90.0), r3.Vector3d(0, 0, 1), r3.Point3d(0, 0, 0))
dup = bridge.transform_geometry(g.Duplicate(), rot)
dup = bridge.transform_geometry(dup, bridge.translation_xform((5.0, 0.0, 0.0)))
stats = dict(bridge.DISPLAY_TESS_STATS)
verts, _tris, _edges = bridge._master_tessellation(kernel.master_of(dup))
check(bridge.DISPLAY_TESS_STATS["meshed"] == stats["meshed"],
      "a rotated + moved copy reuses the mesh")
expect = np.column_stack((-base[:, 1] + 5.0, base[:, 0], base[:, 2]))
check(same_display(np.asarray(verts), expect),
      "rotation then translation compose in the right order")
lo, hi = np.asarray(verts).min(axis=0), np.asarray(verts).max(axis=0)
check(np.allclose(lo, (-20.0 + 5.0, 0.0, 0.0), atol=1e-6)
      and np.allclose(hi, (0.0 + 5.0, 30.0, 10.0), atol=1e-6),
      "the reused mesh spans the moved exact solid", (lo, hi))
scaled = bridge.transform_geometry(g.Duplicate(), r3.Transform.Scale(r3.Point3d(0, 0, 0), 2.0))
stats = dict(bridge.DISPLAY_TESS_STATS)
bridge._master_tessellation(kernel.master_of(scaled))
check(bridge.DISPLAY_TESS_STATS["meshed"] == stats["meshed"] + 1,
      "a scaled copy is re-meshed (deflection is size-dependent)")

ui._gumball_drag = None
print()
if failures:
    print(f"FAIL: {len(failures)} check(s): {failures}")
    sys.exit(1)
print("PASS: gumball Alt-copy reuses the display mesh and defers its frames")
