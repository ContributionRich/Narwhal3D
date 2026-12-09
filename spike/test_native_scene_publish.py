"""Native display-mesh publication (blocker A5) against the Python BMesh path, in the runtime.

Publishes the SAME display buffers both ways and requires identical datablocks: positions,
edge and face topology, smoothing, every attribute, normals, object type, user counts and
collection. Display data only -- the analytic masters are never read back from a mesh.
A runtime without the exported service must refuse by name; that is reported, not hidden.
Runs inside Blender (-b).
"""
import math
import os
from pathlib import Path
import sys
import types

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg
sys.path.insert(0, str(ROOT))
import bpy  # noqa: E402
import numpy as np  # noqa: E402
import rhino3dm as r3  # noqa: E402
from narwhal3d import bridge, commands, kernel, model  # noqa: E402

failures, checks = [], 0


def check(cond, msg):
    global checks
    checks += 1
    if not cond:
        failures.append(msg)
        print("FAIL:", msg)


def finish():
    print(f"{checks - len(failures)}/{checks} checks passed")
    if failures:
        raise SystemExit(1)
    print("NATIVE SCENE PUBLICATION TESTS PASSED")


def counts():
    return len(bpy.data.objects), len(bpy.data.meshes)


try:
    bridge._native_scene()
    available = True
except bridge.NativeScenePublishUnavailable as exc:
    available, absent = False, str(exc)

def runtime_claims_service():
    """Does the runtime's provenance marker say it was built with the scene service?"""
    import json

    marker = Path(bpy.app.binary_path).resolve().parent / ".narwhal3d-native-runtime.json"
    try:
        inputs = json.loads(marker.read_text(encoding="utf-8")).get("patch_inputs", [])
    except (OSError, ValueError):
        return False
    return any(i.get("path") == "native/host_core/host/wm_narwhal_scene.cc" for i in inputs)


if not available:
    check(not runtime_claims_service(),
          "a runtime built with the scene-publication patch must export the service")
    # The flag must never look implemented on a runtime that lacks the service.
    before = counts()
    try:
        bridge.publish_display_spec("Absent", bridge.geometry_display_spec(
            bridge.make_line((0, 0, 0), (1, 0, 0))))
        raised = None
    except bridge.NativeScenePublishUnavailable as exc:
        raised = str(exc)
    check(raised is not None and "nh_scene_publish_mesh" in raised,
          f"an absent service is refused by name: {raised!r}")
    check(counts()[0] == before[0], "a refused publication adds no object")
    print(f"{checks - len(failures)}/{checks} refusal checks passed")
    if failures:
        raise SystemExit(1)
    print(f"NATIVE SCENE PUBLICATION NOT QUALIFIED BY THIS RUNTIME: {absent}")
    raise SystemExit(0)


def arrays(me):
    """Every published array, in order, plus the attribute table."""
    out = {}
    for name, seq, attr, width, dtype in (
            ("co", me.vertices, "co", 3, np.float32),
            ("edges", me.edges, "vertices", 2, np.int32),
            ("loop_start", me.polygons, "loop_start", 1, np.int32),
            ("loop_total", me.polygons, "loop_total", 1, np.int32),
            ("smooth", me.polygons, "use_smooth", 1, np.bool_),
            ("corner_vert", me.loops, "vertex_index", 1, np.int32),
            ("corner_edge", me.loops, "edge_index", 1, np.int32),
            ("poly_normal", me.polygons, "normal", 3, np.float32)):
        a = np.empty(len(seq) * width, dtype=dtype)
        seq.foreach_get(attr, a)
        out[name] = a
    vn = np.empty(len(me.vertex_normals) * 3, dtype=np.float32)
    me.vertex_normals.foreach_get("vector", vn)
    out["vertex_normal"] = vn
    for attribute in me.attributes:
        key = f"attr:{attribute.name}:{attribute.domain}:{attribute.data_type}"
        field = {"FLOAT_VECTOR": "vector", "FLOAT2": "vector", "FLOAT_COLOR": "color",
                 "BYTE_COLOR": "color"}.get(attribute.data_type, "value")
        width = {"FLOAT_VECTOR": 3, "FLOAT2": 2, "FLOAT_COLOR": 4, "BYTE_COLOR": 4,
                 "INT32_2D": 2}.get(attribute.data_type, 1)
        if attribute.data_type == "INT32_2D":
            field = "value"
        a = np.empty(len(attribute.data) * width,
                     dtype=np.bool_ if attribute.data_type == "BOOLEAN" else
                     np.int32 if attribute.data_type in ("INT", "INT32_2D", "INT8") else
                     np.float32)
        attribute.data.foreach_get(field, a)
        out[key] = a
    return out


def same_publication(label, py, nat):
    a, b = arrays(py.data), arrays(nat.data)
    check(sorted(a) == sorted(b), f"{label}: attribute sets differ {sorted(a)} vs {sorted(b)}")
    for key in a:
        if key in b:
            check(a[key].shape == b[key].shape and np.array_equal(a[key], b[key]),
                  f"{label}: {key} differs ({a[key].size} vs {b[key].size} values)")
    check(py.type == nat.type == "MESH", f"{label}: object types {py.type} {nat.type}")
    check([c.name for c in py.users_collection] == [c.name for c in nat.users_collection],
          f"{label}: collections {[c.name for c in py.users_collection]} vs "
          f"{[c.name for c in nat.users_collection]}")
    check((py.users, py.data.users) == (nat.users, nat.data.users),
          f"{label}: user counts {py.users, py.data.users} vs {nat.users, nat.data.users}")
    check(len(py.material_slots) == len(nat.material_slots), f"{label}: material slots")
    check(py.matrix_world == nat.matrix_world, f"{label}: matrices differ")
    check(py.data.validate(verbose=False) is False and nat.data.validate(verbose=False) is False,
          f"{label}: a published mesh needed repair")


noted = []
_note = bridge.note_display_changed


def noting(names, removed=False):
    noted.extend([names] if isinstance(names, str) else list(names))
    return _note(names, removed)


bridge.note_display_changed = noting


def both(label, make, setup=None, faceless=False):
    """`make()` once building a BMesh (published by Python), once recording (published by
    the runtime); the two objects must be identical. `setup` resets producer state."""
    if setup:
        setup()
    py = bridge.bmesh_to_object(f"py_{label}", make())
    if setup:
        setup()
    with bridge.recording_display():
        spec = make()
    check(isinstance(spec, (bridge.DisplayMeshSpec, bridge.DisplayMeshGroup)),
          f"{label}: the producer recorded instead of building")
    del noted[:]
    before = counts()
    nat = bridge.publish_display_spec(f"nat_{label}", spec)
    check(counts() == (before[0] + 1, before[1] + 1), f"{label}: one object + one mesh added")
    check((nat.name, nat.data.name) == (f"nat_{label}", f"nat_{label}"),
          f"{label}: names {nat.name!r}/{nat.data.name!r}")
    same_publication(label, py, nat)
    expected = bridge.CURVE_COLLECTION if faceless else bpy.context.scene.collection.name
    check([c.name for c in nat.users_collection] == [expected],
          f"{label}: published into {[c.name for c in nat.users_collection]}")
    check((nat.name in noted) == faceless, f"{label}: curve pass told iff face-less")
    print(f"{label}: {len(nat.data.vertices)} verts, {len(nat.data.edges)} edges, "
          f"{len(nat.data.polygons)} faces -- identical")
    return py, nat


def geometry(label, geom, setup=None, faceless=False):
    return both(label, lambda: bridge.geometry_to_bmesh(geom), setup, faceless)


# --- 1. Every display producer, one site each. --------------------------------------
box = bridge.make_box((0, 0, 0), (4, 4, 0), 4.0)
cyl = bridge.make_cylinder((2, 2, -1), 1.5, 6.0)
solids = {
    # analytic masters: OCCT's tessellation split at its real edges
    "box_union_cylinder": bridge.boolean_brep(box, cyl, "UNION"),
    "drilled_box": bridge.boolean_brep(box, cyl, "DIFFERENCE"),
    "filleted_box": bridge.bevel_edges_occt(bridge.make_box((0, 0, 0), (4, 4, 0), 4.0), 0.5),
    "torus": bridge.make_torus((0, 0, 0), 4.0, 1.0),
    # untracked primitives: trimmed planar faces and adaptive grids of the brep's own faces
    "box": box,
    "cylinder": bridge.make_cylinder((0, 0, 0), 1.0, 2.0),
    "sphere": bridge.make_sphere((0, 0, 0), 3.0),
}
for label, geom in solids.items():
    py, nat = geometry(label, geom)
    check(len(nat.data.polygons) > 0 and all(p.use_smooth for p in nat.data.polygons),
          f"{label}: every face smooth")
check(kernel.master_of(solids["torus"]) is not None and kernel.master_of(box) is None,
      "fixtures: a master-backed and an untracked solid")

# a mesh-brep (facets): drawn at one sample per face, then welded and split by angle
ball = r3.Mesh()
for i in range(1, 8):                      # a 12 x 8 latitude-longitude ball, poles apart
    for j in range(12):
        t, f = math.pi * i / 8, 2 * math.pi * j / 12
        ball.Vertices.Add(2 * math.sin(t) * math.cos(f), 2 * math.sin(t) * math.sin(f),
                          2 * math.cos(t))
ball.Vertices.Add(0, 0, 2)
ball.Vertices.Add(0, 0, -2)
for i in range(6):
    for j in range(12):
        a, b = i * 12 + j, i * 12 + (j + 1) % 12
        ball.Faces.AddFace(a, a + 12, b + 12, b)
for j in range(12):
    ball.Faces.AddFace(84, j, (j + 1) % 12)
    ball.Faces.AddFace(85, 72 + (j + 1) % 12, 72 + j)
facets = r3.Brep.CreateFromMesh(ball, True)
check(bridge._display_density(facets) == 1, "fixture: a facet brep")
geometry("facet_brep", facets)

# a brep that failed solid adoption: drawn through OCCT without a master
declined = bridge.make_box((10, 0, 0), (2, 3, 0), 1.0)
bridge._DECLINED_ANALYTIC[id(declined)] = declined
geometry("declined_brep", declined)
# ... and its prefetched tessellation without real edges: angle-shaded
master = bridge._occt_operand(box)
pv, pt, pe = bridge.display_tessellation(master)
fp = bridge.curve_fingerprint(declined)


def prefetch_declined():
    bridge._PREFETCH_DECLINED[fp] = [(bridge._flat(pv), bridge._flat(pt, "l"))]


geometry("prefetched_without_edges", declined, prefetch_declined)
torus_master = kernel.master_of(solids["torus"])
tv, tt, _te = bridge.display_tessellation(torus_master)


def prefetch_master():
    bridge._PREFETCH_TESS[id(torus_master)] = (torus_master, bridge._flat(tv), bridge._flat(tt, "l"))


geometry("prefetched_master_without_edges", solids["torus"], prefetch_master)

# an extrusion without a master: the brep path, then the display cache
# coordinates single precision cannot hold, so a cache entry's rounding shows
profile = r3.Polyline([r3.Point3d(0.1, 0.2, 0.3), r3.Point3d(4.3, 0.1, 0.3),
                       r3.Point3d(1.7, 3.1, 0.3), r3.Point3d(0.1, 0.2, 0.3)]).ToNurbsCurve()
extrusion = r3.Extrusion.Create(profile, 6.0, True)
check(kernel.master_of(extrusion) is None, "fixture: an extrusion with no master")
geometry("extrusion_miss", extrusion, bridge.clear_extrusion_display_cache)
moved = extrusion.Duplicate()
moved.Transform(r3.Transform.Translation(30.1, 5.3, 0.7))
hits = bridge.extrusion_display_cache_stats()["hits"]
geometry("extrusion_hit", moved)        # each side hits the entry its miss stored
check(bridge.extrusion_display_cache_stats()["hits"] == hits + 2, "both builds hit the cache")

# a Picture: planar faces with UVs solved against its (sheared) frame
import tempfile  # noqa: E402

image_path = str(Path(tempfile.mkdtemp(prefix="nsp-")) / "picture.png")
_image = bpy.data.images.new("picture source", 4, 4)
_image.filepath_raw, _image.file_format = image_path, "PNG"
_image.save()
picture = bridge.make_picture({"origin": [1, 2, 0], "u": [4, 0, 0], "v": [1, 3, 0.5],
                               "image": image_path})
py, nat = geometry("picture", picture)
check(len(nat.data.uv_layers) == 1, "picture: one UV map")
# a master-backed solid given a texture frame after it was built (`_texture_frame`)
frame = {"origin": [0, 0, 0], "u": [2, 0, 0], "v": [0, 2, 0]}


def textured():
    bm = bridge.geometry_to_bmesh(solids["filleted_box"])
    bridge._apply_picture_uvs(bm, frame)
    return bm


both("textured_master", textured)


def refusal(build):
    try:
        build()
    except ValueError as exc:
        return str(exc)
    return None


# a corrupt (NaN / inf) frame: both paths refuse with the SAME reason, before publishing
for bad in (float("nan"), float("inf")):
    broken = dict(frame, u=[bad, 0, 0])
    legacy = refusal(lambda: bridge._apply_picture_uvs(
        bridge.geometry_to_bmesh(solids["box"]), broken))
    with bridge.recording_display():
        recorded = refusal(lambda: bridge._apply_picture_uvs(
            bridge.geometry_to_bmesh(solids["box"]), broken))
    check(legacy is not None and "non-finite" in legacy and recorded == legacy,
          f"corrupt frame u={bad}: the same refusal ({legacy!r} / {recorded!r})")

# a document mesh: quads and triangles drawn as they are, a repeated face skipped
mesh = r3.Mesh()
for x, y, z in ((0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0), (0.5, 0.5, 1)):
    mesh.Vertices.Add(x, y, z)
mesh.Faces.AddFace(0, 1, 2, 3)
mesh.Faces.AddFace(0, 1, 4)
mesh.Faces.AddFace(1, 2, 4)
mesh.Faces.AddFace(0, 1, 4)
geometry("mesh", mesh)

# text: glyph triangles dissolved into one flat face per region
_layout = bridge.text_layout
bridge.text_layout = lambda _t: ("Hi 8", (1.0, 2.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0),
                                 2.0, "DejaVu Sans")
try:
    py, nat = both("text", lambda: bridge.text_to_bmesh(None))
    check(len(nat.data.polygons) > 0, "text: glyph faces were drawn")
    bridge.text_layout = lambda _t: ("  ", (0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0),
                                     2.0, "DejaVu Sans")
    both("blank_text", lambda: bridge.text_to_bmesh(None), faceless=True)
finally:
    bridge.text_layout = _layout

# MEASURED: the glyph triangles above come out of the dissolve unchanged (553 before and
# after: fresh faces carry no normals yet, so no angle is under the limit). The step is
# therefore proven on a flat fan whose normals are computed first, which it must merge.


def flat_fan():
    bm = bridge._new_bmesh()
    v = [bm.verts.new(p) for p in ((0, 0, 0), (2, 0, 0), (3, 1, 0), (2, 2, 0), (0, 2, 0),
                                   (0, 2, 1), (2, 2, 1))]
    for f in ((0, 1, 2), (0, 2, 3), (0, 3, 4), (4, 3, 6, 5)):
        bm.faces.new([v[i] for i in f])
    bridge._recalc_normals(bm)
    bridge._dissolve_flat(bm, 1e-3)
    return bm


py, nat = both("dissolved_fan", flat_fan)
check(len(nat.data.polygons) == 2, f"dissolve: the flat fan is one face ({len(nat.data.polygons)})")

# surfaces: knot-aware grids, closed seams welded
geometry("plane_surface", r3.PlaneSurface(r3.Plane.WorldXY(), r3.Interval(0, 3),
                                          r3.Interval(0, 2)))
geometry("sphere_surface", r3.Sphere(r3.Point3d(0, 0, 0), 2.0).ToNurbsSurface())
geometry("cylinder_surface", r3.Cylinder(r3.Circle(3.0), 4.0).ToNurbsSurface())

# curves and a point: face-less, published into the app-drawn collection
geometry("line", bridge.make_line((0, 0, 0), (1, 1, 1)), faceless=True)
geometry("circle", bridge.make_circle((0, 0, 0), 5.0), faceless=True)
geometry("polyline", bridge.make_polyline([(0, 0, 0), (2, 0, 0), (2, 2, 1)], degree=1),
         faceless=True)
geometry("point", bridge.make_point((1, 2, 3)), faceless=True)

# --- 2. Edge inputs: every skip of `faces.new`, the orientation repair. -------------
quad = [(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0), (0.5, 0.5, 1)]
tris = [(0, 1, 4), (2, 1, 4), (2, 3, 4), (0, 4, 3), (0, 1, 4), (1, 1, 2), (0, 2, 2), (0, 2, 1)]
both("open_shell", lambda: bridge._tessellation_bmesh(quad, tris, [(0, 1), (1, 4), (0, 2), (3, 1)]))
both("no_real_edges", lambda: bridge._tessellation_bmesh(quad, tris, []))
both("angle_shaded", lambda: bridge._tessellation_bmesh(pv, pt))
# One planar face wound inward: only the orientation pass on the still-connected solid,
# BEFORE the split at real edges, can turn it out again (a lone flat face is ambiguous).
flipped = [tuple(t) for t in pt]
flipped[:2] = [(a, c, b) for a, b, c in flipped[:2]]
both("inward_face", lambda: bridge._tessellation_bmesh(pv, flipped, pe))
flat = (np.asarray(pv, dtype=np.float64).reshape(-1), np.asarray(pt, dtype=np.uint32).reshape(-1),
        np.asarray(pe, dtype=np.uint32).reshape(-1))
both("flat_buffers", lambda: bridge._tessellation_bmesh(
    zip(flat[0][0::3], flat[0][1::3], flat[0][2::3]), zip(flat[1][0::3], flat[1][1::3],
                                                          flat[1][2::3]),
    zip(flat[2][0::2], flat[2][1::2])))

# --- 3. Name collisions resolve exactly as the RNA API does. ------------------------
again_py = bridge.bmesh_to_object("py_box", bridge.geometry_to_bmesh(box))
again_nat = bridge.publish_display_spec("nat_box", bridge.geometry_display_spec(box))
check((again_py.name[3:], again_py.data.name[3:]) == (again_nat.name[4:], again_nat.data.name[4:])
      == ("box.001", "box.001"), f"collision names {again_py.name} {again_nat.name}")

# --- 4. In-place updates: the same object and mesh, rewritten. ----------------------
os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)


def in_place(label, first, second, mutate=None, call=None):
    objects = {}
    for flag in ("", "1"):
        os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
        ob = bridge.bmesh_to_object(f"{label}{flag or '0'}", bridge.geometry_to_bmesh(first))
        if mutate:
            mutate(ob)
        mesh_id = ob.data.session_uid
        before = counts()
        ok = (call or bridge.rebuild_object_mesh)(ob.name, second)
        check(ok and counts() == before and ob.data.session_uid == mesh_id,
              f"{label}: rewritten in place ({flag or 'BMesh'})")
        objects[flag] = ob
    os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
    same_publication(f"in-place {label}", objects[""], objects["1"])
    check(dict(objects[""].data.items()) == dict(objects["1"].data.items()),
          f"in-place {label}: mesh properties")
    print(f"in-place {label}: identical")


in_place("rebuilt_solid", box, solids["filleted_box"])
arc = r3.PolyCurve()
arc.Append(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(3, 0, 0)))
arc.Append(r3.Arc(r3.Point3d(3, 0, 0), r3.Point3d(4, 1, 0), r3.Point3d(3, 2, 0)).ToNurbsCurve())
in_place("rebuilt_polycurve", bridge.make_line((0, 0, 0), (1, 0, 0)), arc)
circle = bridge.make_circle((0, 0, 0), 5.0)


def moved_display(ob):
    ob.matrix_world = Matrix.Translation((7, -2, 1)) @ Matrix.Rotation(0.4, 4, "Z")


from mathutils import Matrix  # noqa: E402

in_place("zoomed_moved_curve", circle, circle, moved_display,
         lambda name, curve: bridge.retessellate_curve_for_view(name, curve, 40.0))
in_place("zoomed_curve", circle, circle, None,
         lambda name, curve: bridge.retessellate_curve_for_view(name, curve, 3.0))

# --- 5. Block definitions: nested, transformed, mixed faces and wires. --------------
from types import SimpleNamespace  # noqa: E402

inner_id, outer_id = "11111111-1111-1111-1111-111111111111", "22222222-2222-2222-2222-222222222222"
xform = r3.Transform.Rotation(0.7, r3.Vector3d(0.3, 0.2, 1), r3.Point3d(-3, 2, 1))
reference = r3.InstanceReference(__import__("uuid").UUID(inner_id), xform)
def_objects = {
    "a": SimpleNamespace(Geometry=solids["filleted_box"]),
    "b": SimpleNamespace(Geometry=bridge.make_line((0, 0, 0), (0, 0, 3))),
    "c": SimpleNamespace(Geometry=reference),
    "d": SimpleNamespace(Geometry=box),
}
definitions = {
    inner_id: SimpleNamespace(Name="inner", GetObjectIds=lambda: ["a", "b"]),
    outer_id: SimpleNamespace(Name="outer", GetObjectIds=lambda: ["d", "c", "b"]),
}
ctx = commands.NarwhalContext(model.NarwhalModel())
for flag in ("", "1"):
    os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
    built = ctx._definition_bmesh(outer_id, definitions, def_objects)
    check(isinstance(built, bridge.DisplayMeshGroup) == bool(flag),
          f"block ({flag or 'BMesh'}): composed as {type(built).__name__}")
    if flag:
        block_nat = bridge.publish_display_spec("nat_block", built, require_vertices=True)
    else:
        block_py = bridge.bmesh_to_object("py_block", built)
os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
same_publication("block", block_py, block_nat)
check(len(block_nat.data.polygons) > 0 and any(not e.use_seam for e in block_nat.data.edges),
      "block: faces and wires drawn")

# --- 6. Refusals change nothing and name their reason. ------------------------------


def bad_spec(**change):
    spec = bridge.DisplayMeshSpec()
    for p in quad:
        spec.verts.new(p)
    spec._faces = [(0, 1, 4)]
    for key, value in change.items():
        setattr(spec, key, value)
    return spec


for label, spec, reason in (
        ("index out of range", bad_spec(_faces=[(0, 1, 9)]), "malformed request"),
        ("collapsed edge", bad_spec(_loose=[(1, 1)]), "malformed request"),
        ("non-finite position", bad_spec(_points=[(0, 0, float("nan"))] + quad[1:]),
         "malformed request"),
        ("unknown step", bad_spec(program=[99]), "malformed request"),
        ("listed split after a weld", bad_spec(program=[bridge.OP_WELD, bridge.OP_SPLIT_LISTED],
                                               params={"weld_distance": 1e-6}),
         "malformed request"),
        ("frame without its step", bad_spec(uv_frame=[0.0] * 9), "malformed request")):
    before = counts()
    try:
        bridge.publish_display_spec("refused", spec)
        message = None
    except bridge.NativeScenePublishRefused as exc:
        message = str(exc)
    check(message is not None and reason in message, f"{label}: refused by name ({message!r})")
    check(counts() == before, f"{label}: nothing added to the scene")
empty = bridge.DisplayMeshGroup()
empty.add(bridge.DisplayMeshSpec())
before = counts()
try:
    bridge.publish_display_spec("refused", empty, require_vertices=True)
    message = None
except bridge.NativeScenePublishRefused as exc:
    message = str(exc)
check(message is not None and "nothing to draw" in message and counts() == before,
      f"an empty block definition is refused: {message!r}")
status, _r = bridge._publish(bad_spec(), name="x", scene="No such scene")
check(status == 4, f"an unknown scene is STALE ({status})")
status, _r = bridge._publish(bad_spec(), name="No such object", replace=True)
check(status == 4, f"replacing an unknown object is STALE ({status})")
wire = bridge.geometry_display_spec(bridge.make_line((0, 0, 0), (1, 0, 0)))
status, _r = bridge._publish(wire, name="x", scene=bpy.context.scene.name, faceless="Absent")
check(status == 10 and counts() == before, f"a missing face-less collection is named ({status})")
function, Part, Request, Result = bridge._native_scene()
import ctypes  # noqa: E402

result = Result()
result.version, result.size = 1, 8
check(function(None, ctypes.byref(result)) == 1, "a short result is refused")

# --- 7. The display paths behind the flag: no Python BMesh at all. ------------------
import bmesh  # noqa: E402

bpy.data.batch_remove(list(bpy.data.objects))
layers = ctx.model.layers()
made = []
_bmesh_new = bmesh.new


def counting_new(*args, **kwargs):
    made.append(1)
    return _bmesh_new(*args, **kwargs)


GEOMETRY = dict(solids, facet_brep=facets, extrusion=extrusion, picture=picture, mesh=mesh,
                surface=r3.Sphere(r3.Point3d(0, 0, 0), 2.0).ToNurbsSurface(),
                line=bridge.make_line((0, 0, 0), (1, 1, 1)), point=bridge.make_point((1, 2, 3)))
bmesh.new = counting_new
try:
    for flag, prefix in (("", "Off"), ("1", "On")):
        os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
        del made[:]
        allocations = {"meshes": [], "objects": []}
        for label, geom in GEOMETRY.items():
            ctx._make_display_object(geom, f"{prefix}_{label}", 0, layers=layers,
                                     allocations=allocations if label == "torus" else None)
        reference_object = SimpleNamespace(Geometry=r3.InstanceReference(
            __import__("uuid").UUID(outer_id), xform))
        shared = {}
        ctx._make_instance_display(reference_object, f"{prefix}_instance", 0, layers,
                                   definitions, def_objects, shared)
        # a second reference to the same definition shares its mesh (S2 object_new)
        second = SimpleNamespace(Geometry=r3.InstanceReference(
            __import__("uuid").UUID(outer_id),
            r3.Transform.Translation(r3.Vector3d(5.5, -1.25, 0.75))))
        ctx._make_instance_display(second, f"{prefix}_instance2", 0, layers,
                                   definitions, def_objects, shared)
        bridge.rebuild_object_mesh(f"{prefix}_box", solids["drilled_box"])
        bridge.retessellate_curve_for_view(f"{prefix}_line", GEOMETRY["line"], 25.0)
        if flag:
            check(not made, f"with the flag no Python BMesh was made ({len(made)})")
            check([o.name for o in allocations["objects"]] == ["On_torus"]
                  and [m.name for m in allocations["meshes"]] == ["On_torus"],
                  "a native publication enters the rollback ledger")
        else:
            check(len(made) > len(GEOMETRY), "without the flag the BMesh path builds")
finally:
    bmesh.new = _bmesh_new
    os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
for label in list(GEOMETRY) + ["instance", "instance2"]:
    off, on = bpy.data.objects[f"Off_{label}"], bpy.data.objects[f"On_{label}"]
    same_publication(f"flag {label}", off, on)
    check([m.name for m in off.data.materials] == [m.name for m in on.data.materials],
          f"flag {label}: materials")
    for prop in ("narwhal_boundary_wires",):
        check(getattr(off.data, prop, None) == getattr(on.data, prop, None),
              f"flag {label}: {prop}")
    check((off.show_all_edges, off.show_wire, dict(off.items()))
          == (on.show_all_edges, on.show_wire, dict(on.items())),
          f"flag {label}: object display flags and properties")
check(bpy.data.objects["On_instance2"].data == bpy.data.objects["On_instance"].data
      and bpy.data.objects["On_instance2"].data.users == 2,
      "flag instance2: shares the first reference's mesh")

# --- 8. S2: object lifecycle, placement and display state, write by write. ---------
from mathutils import Matrix  # noqa: E402,F811

OB, ME = bridge.OWNER_OBJECT, bridge.OWNER_MESH
TOL = bridge.CURVE_DISPLAY_TOL_KEY
boundary = hasattr(bpy.types.Mesh, "narwhal_boundary_wires")


def twin(name):
    return bridge.bmesh_to_object(name, bridge.geometry_to_bmesh(box))


def typed(items):
    return {k: (type(v).__name__, v) for k, v in items}


def state(ob):
    """Everything the S2 writes can touch, typed (an int is not a float is not a bool)."""
    return (ob.hide_viewport, ob.hide_render, ob.show_wire, ob.show_all_edges,
            ob.visible_get(), [tuple(r) for r in ob.matrix_world], typed(ob.items()),
            getattr(ob.data, "narwhal_boundary_wires", None), typed(ob.data.items()))


def refused(call):
    try:
        call()
    except bridge.NativeScenePublishRefused as exc:
        return str(exc)
    return None


matrix = (Matrix.Translation((1.25, -3.5, 2.0)) @ Matrix.Rotation(0.3, 4, "X")
          @ Matrix.Scale(2.0, 4, (1.0, 0.5, 3.0)))
py, nat = twin("s2_py"), twin("s2_nat")
for ob in (py, nat):
    ob["narwhal_instance_layer"] = "was a string"  # replaced by an int: a new property
    ob.data[TOL] = 0.5                               # assigned in place
bpy.context.view_layer.update()
nat.visible_get()  # synced: only the writes below may mark the view layer for a resync
batch = [(OB, nat.name, "bool", name, True)
         for name in ("hide_viewport", "hide_render", "show_wire", "show_all_edges")]
batch += [(OB, nat.name, "matrix", "matrix_world", matrix),
          (OB, nat.name, "idp_string", "narwhal_instance_definition", "définition-7"),
          (OB, nat.name, "idp_int", "narwhal_instance_layer", 7),
          (OB, nat.name, "idp_bool", "narwhal_picture", True),
          (ME, nat.data.name, "idp_double", TOL, 0.1)]
if boundary:
    batch.append((ME, nat.data.name, "bool", "narwhal_boundary_wires", True))
bridge.set_display_properties(batch)
# read BEFORE the Python writes below, which would resync the whole view layer anyway
natural = state(nat)
check(not natural[4], "S2: a hidden object is hidden in the view layer (update ran)")
py.hide_viewport = py.hide_render = py.show_wire = py.show_all_edges = True
py.matrix_world = matrix
py["narwhal_instance_definition"] = "définition-7"
py["narwhal_instance_layer"] = 7
py["narwhal_picture"] = True
py.data[TOL] = 0.1
if boundary:
    py.data.narwhal_boundary_wires = True
check(state(py) == natural, f"S2 property batch: identical state\n{state(py)}\n{natural}")
# in place: same types assigned again, flags cleared
bridge.set_display_properties([
    (OB, nat.name, "bool", "hide_viewport", False), (OB, nat.name, "bool", "hide_render", False),
    (OB, nat.name, "idp_string", "narwhal_instance_definition", "a longer definition key"),
    (OB, nat.name, "idp_int", "narwhal_instance_layer", -2),
    (OB, nat.name, "idp_bool", "narwhal_picture", False)])
natural = state(nat)
check(natural[4], "S2: shown again in the view layer")
py.hide_viewport = py.hide_render = False
py["narwhal_instance_definition"] = "a longer definition key"
py["narwhal_instance_layer"] = -2
py["narwhal_picture"] = False
check(state(py) == natural, "S2 in-place re-assignment: identical state")
# refusals: named, and nothing of the batch applied
before = state(nat)
for label, entries, reason in (
        ("a stale owner late in the batch",
         [(OB, nat.name, "bool", "show_wire", False), (OB, "No such object", "bool",
                                                      "show_wire", False)],
         "unknown scene or object"),
        ("a property the display never writes",
         [(OB, nat.name, "bool", "show_wire", False), (OB, nat.name, "bool", "select", True)],
         "malformed request"),
        ("a matrix on a mesh",
         [(OB, nat.name, "bool", "show_wire", False), (ME, nat.data.name, "matrix",
                                                       "matrix_world", matrix)],
         "malformed request"),
        ("a non-finite tolerance",
         [(OB, nat.name, "bool", "show_wire", False), (ME, nat.data.name, "idp_double", TOL,
                                                       float("nan"))],
         "malformed request")):
    message = refused(lambda: bridge.set_display_properties(entries))
    check(message is not None and reason in message, f"S2 {label}: refused ({message!r})")
    check(state(nat) == before, f"S2 {label}: nothing of the batch applied")

# object_new: a block instance sharing an existing mesh
counts_before = counts()
users = py.data.users
legacy = bpy.data.objects.new("s2_shared", py.data)
bpy.context.scene.collection.objects.link(legacy)
native = bridge.new_shared_object("s2_shared", py.data)
check(counts() == (counts_before[0] + 2, counts_before[1]), "S2 object_new: no new mesh")
check((legacy.name, native.name) == ("s2_shared", "s2_shared.001"),
      f"S2 object_new: Blender's unique naming ({legacy.name}, {native.name})")
check(native.data == py.data and py.data.users == users + 2
      and (legacy.users, legacy.type, [c.name for c in legacy.users_collection],
           list(legacy.matrix_world))
      == (native.users, native.type, [c.name for c in native.users_collection],
          list(native.matrix_world)), "S2 object_new: the same object as objects.new + link")
message = refused(lambda: bridge.new_shared_object("s2_stale", SimpleNamespace(name="Nope")))
check(message is not None and "unknown" in message and counts()[0] == counts_before[0] + 2,
      f"S2 object_new: an unknown mesh is refused ({message!r})")

# remove: objects, then only the meshes they left without users
removed = {}
for flag in ("", "1"):
    os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
    keep = twin(f"rm{flag}_keep")
    sharer = bpy.data.objects.new(f"rm{flag}_sharer", keep.data)
    bpy.context.scene.collection.objects.link(sharer)
    alone = twin(f"rm{flag}_alone")
    mesh_names = (keep.data.name, alone.data.name)
    n = bridge.remove_display_objects([sharer, alone, None])
    removed[flag] = (n, keep.name in bpy.data.objects, mesh_names[0] in bpy.data.meshes,
                     mesh_names[1] in bpy.data.meshes, keep.data.users)
os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(removed[""] == removed["1"] == (2, True, True, False, 1),
      f"S2 remove: same objects and orphan meshes removed {removed}")
before = counts()
message = refused(lambda: bridge._remove_native(["rm_keep", "No such object"]))
check(message is not None and "unknown" in message and counts() == before,
      f"S2 remove: a stale name refuses the whole batch ({message!r})")

# visibility from the document's object modes
modes = SimpleNamespace(file=SimpleNamespace(Objects=[
    SimpleNamespace(Attributes=SimpleNamespace(Name=n, Mode=m))
    for n, m in (("vis_a", r3.ObjectMode.Hidden), ("vis_b", r3.ObjectMode.Normal),
                 ("vis_c", r3.ObjectMode.Locked), ("vis_missing", r3.ObjectMode.Hidden))]))
seen = {}
for flag in ("", "1"):
    os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
    for n in ("vis_a", "vis_b", "vis_c"):
        if n not in bpy.data.objects:
            twin(n)
        ob = bpy.data.objects[n]
        ob.hide_viewport, ob.hide_render = n == "vis_b", n == "vis_b"
    hidden = bridge.apply_document_visibility(modes)
    seen[flag] = (hidden, [(bpy.data.objects[n].hide_viewport, bpy.data.objects[n].hide_render,
                            bpy.data.objects[n].visible_get()) for n in ("vis_a", "vis_b",
                                                                         "vis_c")])
os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(seen[""] == seen["1"] and seen[""][0] == 1, f"S2 visibility: identical {seen}")

# the app-drawn collection: created, linked, hidden in every view layer, flagged
second_layer = bpy.context.scene.view_layers.new("S2 second layer")


def collection_state():
    coll = bpy.data.collections.get(bridge.CURVE_COLLECTION)
    if coll is None:
        return None
    return (coll.users, bpy.context.scene.collection.children.get(coll.name) is not None,
            [lc.hide_viewport for vl in bpy.context.scene.view_layers
             for lc in vl.layer_collection.children if lc.collection == coll],
            getattr(coll, "narwhal_app_drawn", None), len(coll.objects))


states = {}
for flag in ("", "1"):
    os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
    old = bpy.data.collections.get(bridge.CURVE_COLLECTION)
    if old is not None:
        bpy.data.collections.remove(old)
    absent = bridge.curve_collection(create=False)
    made_ = bridge.curve_collection()
    fresh = collection_state()
    # unlinked from the scene and shown again: a second call restores all of it
    bpy.context.scene.collection.children.unlink(made_)
    if hasattr(made_, "narwhal_app_drawn"):
        made_.narwhal_app_drawn = False
    again = bridge.curve_collection(create=False)
    states[flag] = (absent, made_ is not None and made_.name, fresh, again is not None,
                    collection_state())
os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(states[""] == states["1"] and states["1"][2][2] == [True, True],
      f"S2 app collection: identical {states}")

# --- 9. S3 materials, mesh-only publication, scene removal, interaction matrices. ----
from narwhal3d.state import app_state  # noqa: E402


def material_state(mat):
    """A display material as the viewport and render see it: nodes, links, values."""
    if mat is None:
        return None
    tree = mat.node_tree
    nodes = sorted((n.name, n.bl_idname, tuple(n.location),
                    getattr(getattr(n, "image", None), "name", None)) for n in tree.nodes)
    links = sorted((k.from_node.name, k.from_socket.identifier, k.to_node.name,
                    k.to_socket.identifier) for k in tree.links)
    bsdf = tree.nodes.get("Principled BSDF")
    values = (tuple(bsdf.inputs["Base Color"].default_value),
              bsdf.inputs["Alpha"].default_value) if bsdf else None
    return (mat.name, mat.users, nodes, links, values, tuple(mat.diffuse_color))


def slots(mesh):
    return [m.name if m else None for m in mesh.materials]


def both_materials(label, apply, names):
    """`apply(mesh)` on a fresh twin with the flag off, then (materials of ``names``
    removed) on another with it on: identical materials, slots and log lines."""
    seen = {}
    for flag in ("", "1"):
        for old in [m for m in bpy.data.materials if any(m.name.startswith(n) for n in names)]:
            bpy.data.materials.remove(old)
        os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
        ob = twin(f"s3{flag}_{label}")
        app_state.history.clear()
        try:
            apply(ob)
            apply(ob)                      # a second time: found by name, appended again
        finally:
            os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
        seen[flag] = ([material_state(bpy.data.materials.get(n)) for n in names],
                      slots(ob.data), list(app_state.history),
                      sorted(m.name for m in bpy.data.materials), len(bpy.data.images))
    check(seen[""] == seen["1"], f"S3 {label}: identical\n{seen['']}\n{seen['1']}")
    return seen["1"]


layers3 = [{"color": (12, 200, 77)}, {"color": (255, 0, 128)}]
got = both_materials("layer", lambda ob: ctx._apply_layer_material(ob, 1, layers3),
                     ["narwhal_layer_1"])
check(got[0][0] is not None and got[1] == ["narwhal_layer_1"] * 2,
      f"S3 layer: one material, two slots ({got[1]})")
got = both_materials("picture", lambda ob: (
    commands._picture_display_material(image_path, ob.data)
    if os.environ.get(bridge.NATIVE_SCENE_PUBLISH_ENV) else
    ob.data.materials.append(commands._picture_display_material(image_path))),
    [f"narwhal_picture:{os.path.abspath(image_path)}"])
check(got[0][0] is not None and len(got[0][0][3]) >= 2
      and any(node[3] for node in got[0][0][2]), f"S3 picture: textured and linked {got[0]}")
missing = str(Path(image_path).with_name("missing.png"))
got = both_materials("unreadable", lambda ob: (
    commands._picture_display_material(missing, ob.data)
    if os.environ.get(bridge.NATIVE_SCENE_PUBLISH_ENV) else
    ob.data.materials.append(commands._picture_display_material(missing))),
    [f"narwhal_picture:{missing}"])
check(any("cannot be read" in line for line in got[2]), f"S3 unreadable: logged ({got[2]})")
deep = "/" + "/".join(["d" * 60] * 6) + "/picture.png"     # a name the runtime truncates
got = both_materials("long_name", lambda ob: (
    commands._picture_display_material(deep, ob.data)
    if os.environ.get(bridge.NATIVE_SCENE_PUBLISH_ENV) else
    ob.data.materials.append(commands._picture_display_material(deep))), ["narwhal_picture:/ddd"])
check(len(set(got[1])) == 2, f"S3 long name: never found again, two materials ({got[1]})")
before = (len(bpy.data.materials), counts())
message = refused(lambda: bridge.append_display_material(
    SimpleNamespace(name="No such mesh"), 1, "narwhal_layer_9", color=(0, 0, 0, 1)))
check(message is not None and "unknown" in message
      and (len(bpy.data.materials), counts()) == before,
      f"S3: an unknown mesh is refused before a material is made ({message!r})")

# mesh-only publication (the library thumbnail scene)
before = counts()
legacy_bm = bridge.geometry_to_bmesh(solids["drilled_box"])
legacy = bpy.data.meshes.new("Library thumbnail display")
legacy_bm.to_mesh(legacy)
legacy_bm.free()
with bridge.recording_display():
    spec = bridge.geometry_to_bmesh(solids["drilled_box"])
native = bridge.publish_display_mesh("Library thumbnail display", spec)
check(counts() == (before[0], before[1] + 2) and native.name == "Library thumbnail display.001"
      and native.users == legacy.users == 0, "S3 mesh-only: a mesh and no object")
a, b = arrays(legacy), arrays(native)
check(sorted(a) == sorted(b) and all(np.array_equal(a[k], b[k]) for k in a),
      "S3 mesh-only: identical mesh data")

# scene removal: objects, their unused meshes, and other data kinds left alone
removal = {}
for flag in ("", "1"):
    os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
    keep = twin(f"del{flag}_keep")
    sharer = bpy.data.objects.new(f"del{flag}_sharer", keep.data)
    bpy.context.scene.collection.objects.link(sharer)
    alone = twin(f"del{flag}_alone")
    lens = bpy.data.cameras.new(f"del{flag}_lens")
    camera = bpy.data.objects.new(f"del{flag}_camera", lens)
    bpy.context.scene.collection.objects.link(camera)
    data = (keep.data.name, alone.data.name, lens.name)
    commands._remove_display_objects([sharer, alone, camera])
    removal[flag] = (sharer.name if False else None, f"del{flag}_sharer" in bpy.data.objects,
                     f"del{flag}_camera" in bpy.data.objects, data[0] in bpy.data.meshes,
                     data[1] in bpy.data.meshes, data[2] in bpy.data.cameras,
                     keep.data.users)
    commands._remove_object_from_scene(keep)
    removal[flag] += (f"del{flag}_keep" in bpy.data.objects, data[0] in bpy.data.meshes)
os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(removal[""] == removal["1"] == (None, False, False, True, False, True, 1, False, False),
      f"S3 scene removal: identical {removal}")

# rollback of a publication's own allocations: objects only, then OUR unused meshes
rolled = {}
for flag in ("", "1"):
    os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
    ours = twin(f"rb{flag}_ours")
    foreign = twin(f"rb{flag}_foreign")
    allocated, reassigned = ours.data, foreign.data
    ours.data = reassigned                 # a callback swapped in an unrelated mesh
    spare = bpy.data.meshes.new(f"rb{flag}_spare")
    used = twin(f"rb{flag}_used").data
    gone = bpy.data.meshes.new(f"rb{flag}_gone")
    bpy.data.meshes.remove(gone)           # deleted by someone else: skipped
    names = (allocated.name, reassigned.name, spare.name, used.name)
    ctx._remove_publication_allocations(
        {"objects": [ours, foreign], "meshes": [allocated, spare, used, gone]})
    rolled[flag] = tuple(n in bpy.data.meshes for n in names) + (
        f"rb{flag}_ours" in bpy.data.objects, f"rb{flag}_foreign" in bpy.data.objects)
os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(rolled[""] == rolled["1"] == (False, True, False, True, False, False),
      f"S3 rollback: identical {rolled}")

# interaction matrices
moved = {}
for flag in ("", "1"):
    os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
    ob = twin(f"mx{flag}")
    bridge.set_matrix_world(ob, matrix @ ob.matrix_world)
    bridge.set_matrix_world(ob, Matrix.Translation((0.1, 0.2, 0.3)) @ ob.matrix_world)
    moved[flag] = [tuple(r) for r in ob.matrix_world]
os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(moved[""] == moved["1"], f"S3 interaction matrices: identical {moved}")

# a whole rebuild: every object removed, cameras and lights keep their data
os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = "1"
try:
    datas = (len(bpy.data.cameras), len(bpy.data.lights))
    ctx.rebuild_display()
finally:
    os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(len(bpy.data.objects) == 0 and (len(bpy.data.cameras), len(bpy.data.lights)) == datas
      and not [m for m in bpy.data.meshes if m.users == 0 and m.name.startswith("s2")],
      f"S3 rebuild: no object left, other data kept ({datas})")

# --- 10. S4 selection, the thumbnail scene, the startup check. ----------------------


def selection_state(prefix):
    view_layer = bpy.context.view_layer
    obs = sorted((o for o in bpy.data.objects if o.name.startswith(prefix)),
                 key=lambda o: o.name)
    active = view_layer.objects.active
    return ([(o.name[len(prefix):], o.select_get()) for o in obs],
            active.name[len(prefix):] if active is not None else None)


picks = {}
for flag in ("", "1"):
    os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
    p = f"sel{flag}_"
    obs = [twin(f"{p}{k}") for k in ("a", "b", "c", "d")]
    hidden = obs[3]
    bpy.context.view_layer.objects.active = None
    bpy.context.view_layer.update()
    steps = []
    # select_by_names: the plan's writes and the active object
    found = ctx.select_by_names([f"{p}B", f"{p}c"], already_expanded=True)
    steps.append((sorted(n[len(p):] for n in found), selection_state(p)))
    found = ctx.select_by_names([f"{p}a"], already_expanded=True)
    steps.append((sorted(n[len(p):] for n in found), selection_state(p)))
    # an object outside the view layer: select_set refuses, skipped, not raised
    bpy.context.scene.collection.objects.unlink(hidden)
    applied = bridge.apply_selection(select=[hidden, obs[1]], deselect=[obs[0]])
    steps.append((applied, selection_state(p)))
    # active cleared, then set by name; a missing name leaves it alone
    bridge.apply_selection(active=None)
    steps.append(selection_state(p))
    bridge.apply_selection(active=f"{p}c")
    bridge.apply_selection(active=f"{p}no such object")
    steps.append(selection_state(p))
    picks[flag] = steps
os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(picks[""] == picks["1"], f"S4 selection: identical\n{picks['']}\n{picks['1']}")
check(picks["1"][2][0] == 2 and picks["1"][0][1][1] == "b",
      f"S4 selection: a refused select_set is skipped; active follows the plan {picks['1']}")
os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = "1"
try:
    functions = bridge._native_lifecycle()[0]
    import ctypes  # noqa: E402,F811

    bad = functions["Select"](1, 8, None, 0, None, 0, None, 0, 0)
    applied = ctypes.c_uint64(0)
    status = functions["select"](ctypes.byref(bad), ctypes.byref(applied))
finally:
    os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(status == 1, f"S4: a short selection request is refused ({status})")

# the thumbnail scene: the same image and no datablock left behind
from narwhal3d import library_geometry  # noqa: E402

thumb_model = model.NarwhalModel()
thumb_model.add_object(bridge.make_box((0, 0, 0), (4, 4, 0), 3.0), "Box")
thumb_model.add_object(bridge.make_cylinder((6, 2, 0), 1.0, 3.0), "Cylinder")
wire_model = model.NarwhalModel()
wire_model.add_object(bridge.make_circle((0, 0, 0), 5.0), "Circle")
wire_model.add_object(bridge.make_line((0, 0, 0), (3, 4, 0)), "Line")
pic_model = model.NarwhalModel()
pic_model.add_object(bridge.make_picture({"origin": [0, 0, 0], "u": [4, 0, 0],
                                          "v": [0, 3, 0], "image": image_path}), "Picture")


def datablocks():
    return {k: sorted(x.name for x in getattr(bpy.data, k)) for k in (
        "objects", "meshes", "curves", "cameras", "materials", "worlds", "scenes", "images")}


thumbs = {}
for flag in ("", "1"):
    os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
    try:
        for label, m in (("solids", thumb_model), ("wires", wire_model), ("picture", pic_model)):
            before = datablocks()
            out = Path(tempfile.mkdtemp(prefix="nsp-thumb-")) / f"{label}.png"
            library_geometry._thumbnail(m, out)
            image = bpy.data.images.load(str(out))
            pixels = np.empty(len(image.pixels), dtype=np.float32)
            image.pixels.foreach_get(pixels)
            size = tuple(image.size)
            bpy.data.images.remove(image)
            after = datablocks()
            thumbs[(flag, label)] = (size, pixels, before == after or {
                k: sorted(set(after[k]) ^ set(before[k])) for k in after
                if after[k] != before[k]})
    finally:
        os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
for label in ("solids", "wires", "picture"):
    (s0, p0, c0), (s1, p1, c1) = thumbs[("", label)], thumbs[("1", label)]
    check(s0 == s1 == (256, 256) and np.array_equal(p0, p1) and p0.max() > 0,
          f"S6 thumbnail {label}: identical image ({s0}/{s1}, "
          f"max diff {float(np.abs(p0 - p1).max()) if p0.shape == p1.shape else 'shape'})")
    check(c1 is True or c1 == c0,
          f"S6 thumbnail {label}: the scene leaves what Python left ({c0} / {c1})")
before = datablocks()
message = None
os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = "1"
try:
    bridge.set_rna(bpy.context.scene, [("render.resolution_x", 300),
                                       ("render.no_such_setting", 1)])
except bridge.NativeScenePublishRefused as exc:
    message = str(exc)
finally:
    os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(message is not None and "malformed" in message
      and bpy.context.scene.render.resolution_x != 300,
      f"S6: a path outside the thumbnail allowlist refuses the whole batch ({message!r})")

os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = "1"
try:
    bridge.set_rna(bpy.context.scene, [("render.resolution_x", 300),
                                       ("render.engine", "NO_SUCH_ENGINE")])
    message = None
except bridge.NativeScenePublishRefused as exc:
    message = str(exc)
finally:
    os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(message is not None and "failed" in message
      and bpy.context.scene.render.resolution_x != 300,
      f"S6: an unknown enum late in the batch refuses all of it ({message!r})")

# wires as POLY splines, point by point (weights included), and their curve settings
splined = {}
for flag in ("", "1"):
    os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = flag
    try:
        curve = bridge.new_data("curves", f"wires{flag}", "CURVE")
        bridge.set_rna(curve, [("dimensions", "3D"), ("bevel_depth", 0.25),
                               ("bevel_resolution", 0)])
        bridge.curve_polylines(curve, [((0, 0, 0), (1.5, 2.25, -3)), ((1, 1, 1), (2, 0, 0.125))])
        splined[flag] = (curve.dimensions, curve.bevel_depth, curve.bevel_resolution,
                         [(s.type, [tuple(p.co) for p in s.points]) for s in curve.splines])
        bridge.remove_data([curve])
        splined[flag] += (f"wires{flag}" in bpy.data.curves,)
    finally:
        os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(splined[""] == splined["1"], f"S6 wires: identical splines {splined}")

# Windows: the executable is reached through its module handle (CDLL(None) cannot name
# it). Emulated here: GetModuleHandleW(NULL) answers this process's own handle.
import ctypes  # noqa: E402,F811

real_platform, had_windll = sys.platform, hasattr(ctypes, "WinDLL")
asked = []


class FakeKernel32:
    class GetModuleHandleW:
        argtypes = restype = None

        def __new__(cls, name):
            asked.append(name)
            return ctypes.CDLL(None)._handle


ctypes.WinDLL = lambda name, **_k: FakeKernel32 if name == "kernel32" else None
sys.platform = "win32"
try:
    exe = bridge._executable_module()
    resolved = all(hasattr(exe, f"nh_scene_{n}") for n in (
        "publish_mesh", "set_properties", "object_new", "remove", "app_collection",
        "append_material", "select", "rna_set", "data_new", "data_remove", "polylines",
        "render"))
finally:
    sys.platform = real_platform
    if not had_windll:
        del ctypes.WinDLL
check(asked == [None] and resolved and exe._handle == ctypes.CDLL(None)._handle,
      f"Windows: every entry point through GetModuleHandleW(NULL) ({asked}, {resolved})")

# startup: an absent service is refused once, by name, before the UI registers
check(bridge.require_native_scene_service() is False, "startup: without the flag, no check")
os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = "1"
try:
    check(bridge.require_native_scene_service() is True, "startup: a full runtime passes")
    import ctypes  # noqa: E402,F811

    real_cdll, saved = ctypes.CDLL, bridge._NATIVE_LIFECYCLE

    class Stale:
        def __init__(self, *_a, **_k):
            self._real = real_cdll(None)

        def __getattr__(self, name):
            if name == "nh_scene_select":
                raise AttributeError("undefined symbol: nh_scene_select")
            return getattr(self._real, name)

    ctypes.CDLL, bridge._NATIVE_LIFECYCLE = Stale, None
    try:
        bridge.require_native_scene_service()
        named = None
    except bridge.NativeScenePublishUnavailable as exc:
        named = str(exc)
    finally:
        ctypes.CDLL, bridge._NATIVE_LIFECYCLE = real_cdll, saved
    check(named is not None and "nh_scene_select" in named,
          f"startup: a stale runtime is refused by name ({named!r})")
    import importlib.util  # noqa: E402

    spec = importlib.util.spec_from_file_location(
        "narwhal3d_init_probe", ROOT / "narwhal3d" / "__init__.py",
        submodule_search_locations=[str(ROOT / "narwhal3d")])
    init = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(init)
    order = []
    real_require = bridge.require_native_scene_service
    bridge.require_native_scene_service = lambda: order.append("check") or (
        _ for _ in ()).throw(bridge.NativeScenePublishUnavailable("stale"))
    sys.modules["narwhal3d_init_probe"] = init
    sys.modules["narwhal3d_init_probe.bridge"] = bridge
    sys.modules["narwhal3d_init_probe.ui"] = types.SimpleNamespace(
        register=lambda: order.append("ui"))
    try:
        init.register()
        raised = False
    except bridge.NativeScenePublishUnavailable:
        raised = True
    finally:
        bridge.require_native_scene_service = real_require
    check(raised and order == ["check"],
          f"startup: register() refuses before the UI registers ({order})")
finally:
    os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
finish()
