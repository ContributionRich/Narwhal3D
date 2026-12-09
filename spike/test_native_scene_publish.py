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
        ctx._make_instance_display(reference_object, f"{prefix}_instance", 0, layers,
                                   definitions, def_objects, {})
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
for label in list(GEOMETRY) + ["instance"]:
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
finish()
