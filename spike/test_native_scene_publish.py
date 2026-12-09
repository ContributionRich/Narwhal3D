"""Native display-mesh publication (blocker A5) against the Python BMesh path, in the runtime.

Publishes the SAME display buffers both ways and requires identical datablocks: positions,
edge and face topology, smoothing, every attribute, normals, object type, user counts and
collection. Display data only -- the analytic masters are never read back from a mesh.
A runtime without the exported service must refuse by name; that is reported, not hidden.
Runs inside Blender (-b).
"""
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
        bridge.publish_display_mesh("Absent", [(0, 0, 0), (1, 0, 0), (0, 1, 0)], [(0, 1, 2)], [])
        raised = None
    except bridge.NativeScenePublishUnavailable as exc:
        raised = str(exc)
    check(raised is not None and "nh_scene_publish_display_mesh" in raised,
          f"an absent service is refused by name: {raised!r}")
    check(counts() == before, "a refused publication adds nothing")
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
    check([c.name for c in py.users_collection] == [c.name for c in nat.users_collection]
          == [bpy.context.scene.collection.name], f"{label}: collections differ")
    check((py.users, py.data.users) == (nat.users, nat.data.users),
          f"{label}: user counts {py.users, py.data.users} vs {nat.users, nat.data.users}")
    check(len(py.material_slots) == len(nat.material_slots), f"{label}: material slots")
    check(py.matrix_world == nat.matrix_world, f"{label}: matrices differ")
    check(py.data.validate(verbose=False) is False and nat.data.validate(verbose=False) is False,
          f"{label}: a published mesh needed repair")


def publish_both(label, verts, tris, edges):
    py = bridge.bmesh_to_object(f"py_{label}", bridge._tessellation_bmesh(verts, tris, edges))
    before = counts()
    nat = bridge.publish_display_mesh(f"nat_{label}", verts, tris, edges)
    check(counts() == (before[0] + 1, before[1] + 1), f"{label}: one object + one mesh added")
    check((nat.name, nat.data.name) == (f"nat_{label}", f"nat_{label}"),
          f"{label}: names {nat.name!r}/{nat.data.name!r}")
    same_publication(label, py, nat)
    return py, nat


# --- 1. Real analytic masters: what the main display-proxy path publishes. ----------
box = bridge.make_box((0, 0, 0), (4, 4, 0), 4.0)
cyl = bridge.make_cylinder((2, 2, -1), 1.5, 6.0)
solids = {
    "box": box,
    "cylinder": bridge.make_cylinder((0, 0, 0), 1.0, 2.0),
    "sphere": bridge.make_sphere((0, 0, 0), 3.0),
    "torus": bridge.make_torus((0, 0, 0), 4.0, 1.0),
    "box_union_cylinder": bridge.boolean_brep(box, cyl, "UNION"),
    # A concave wall: orientation is re-decided per region after the split.
    "drilled_box": bridge.boolean_brep(box, cyl, "DIFFERENCE"),
    "filleted_box": bridge.bevel_edges_occt(bridge.make_box((0, 0, 0), (4, 4, 0), 4.0), 0.5),
}
for label, geom in solids.items():
    master = kernel.master_of(geom) or bridge._occt_operand(geom)
    check(master is not None, f"{label}: fixture has an analytic master")
    if master is None:
        continue
    verts, tris, edges = bridge.display_tessellation(master)
    py, nat = publish_both(label, verts, tris, edges)
    check(len(nat.data.polygons) > 0 and any(not p.use_smooth for p in nat.data.polygons) is False,
          f"{label}: every face smooth")
    print(f"{label}: {len(nat.data.vertices)} verts, {len(nat.data.edges)} edges, "
          f"{len(nat.data.polygons)} faces -- identical")

# --- 2. Inputs that exercise every skip and the orientation repair. ----------------
quad = [(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0), (0.5, 0.5, 1)]
# inconsistent winding, a repeated face, collapsed triangles, an edge that is not a mesh edge
tris = [(0, 1, 4), (2, 1, 4), (2, 3, 4), (0, 4, 3), (0, 1, 4), (1, 1, 2), (0, 2, 2), (0, 2, 1)]
publish_both("open_shell", quad, tris, [(0, 1), (1, 4), (0, 2), (3, 1)])
publish_both("no_real_edges", quad, tris, [])
master = bridge._occt_operand(box)
pv, pt, pe = bridge.display_tessellation(master)
flat = (np.asarray(pv, dtype=np.float64).reshape(-1), np.asarray(pt, dtype=np.uint32).reshape(-1),
        np.asarray(pe, dtype=np.uint32).reshape(-1))
# One planar face wound inward: only the orientation pass on the still-connected solid,
# BEFORE the split at real edges, can turn it out again (a lone flat face is ambiguous).
flipped = [tuple(t) for t in pt]
flipped[:2] = [(a, c, b) for a, b, c in flipped[:2]]
publish_both("inward_face", pv, flipped, pe)
py = bridge.bmesh_to_object("py_flat", bridge._tessellation_bmesh(pv, pt, pe))
nat = bridge.publish_display_mesh("nat_flat", memoryview(flat[0]), memoryview(flat[1]),
                                  memoryview(flat[2]))
same_publication("flat buffers (prepared display layout)", py, nat)

# --- 3. Name collisions resolve exactly as the RNA API does. ------------------------
again_py = bridge.bmesh_to_object("py_box", bridge._tessellation_bmesh(pv, pt, pe))
again_nat = bridge.publish_display_mesh("nat_box", pv, pt, pe)
check((again_py.name[3:], again_py.data.name[3:]) == (again_nat.name[4:], again_nat.data.name[4:])
      == ("box.001", "box.001"), f"collision names {again_py.name} {again_nat.name}")

# --- 4. Refusals change nothing and name their reason. ------------------------------
for label, args, reason in (
        ("index out of range", (quad, [(0, 1, 9)], []), "malformed request"),
        ("collapsed edge", (quad, [(0, 1, 2)], [(1, 1)]), "malformed request"),
        ("non-finite position", ([(0, 0, float("nan")), (1, 0, 0), (0, 1, 0)], [(0, 1, 2)], []),
         "malformed request"),
        ("every triangle collapsed", (quad, [(0, 0, 1), (2, 2, 2)], []), "every triangle collapsed"),
        ("ragged buffer", ([0.0, 1.0], [(0, 1, 2)], []), "ragged")):
    before = counts()
    try:
        bridge.publish_display_mesh("refused", *args)
        message = None
    except bridge.NativeScenePublishRefused as exc:
        message = str(exc)
    check(message is not None and reason in message, f"{label}: refused by name ({message!r})")
    check(counts() == before, f"{label}: nothing added to the scene")
function, Mesh, Result = bridge._native_scene()
import ctypes  # noqa: E402

pos = np.asarray(quad, dtype=np.float64).reshape(-1)
tri = np.asarray([0, 1, 4], dtype=np.uint32)
request = Mesh(1, ctypes.sizeof(Mesh), b"No such scene", b"x", pos.ctypes.data, tri.ctypes.data,
               None, 5, 1, 0, 0, 0)
result = Result()
result.version, result.size = 1, ctypes.sizeof(Result)
before = counts()
check(function(ctypes.byref(request), ctypes.byref(result)) == 4 and counts() == before,
      "an unknown scene is STALE and adds nothing")
result.size = 8
check(function(ctypes.byref(request), ctypes.byref(result)) == 1, "a short result is refused")

# --- 5. The main display-proxy path behind the flag. --------------------------------
# Master-backed results publish natively; a primitive with no registered master and a
# curve keep the BMesh path.
FLAGGED = ("torus", "box_union_cylinder", "filleted_box", "box")
bpy.data.batch_remove(list(bpy.data.objects))
ctx = commands.NarwhalContext(model.NarwhalModel())
layers = ctx.model.layers()
calls = []
original = bridge.bmesh_to_object


def counting(*args, **kwargs):
    calls.append(args[0])
    return original(*args, **kwargs)


bridge.bmesh_to_object = counting
try:
    os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
    for label in FLAGGED:
        ctx._make_display_object(solids[label], f"Off_{label}", 0, layers=layers)
    off_calls = list(calls)
    os.environ[bridge.NATIVE_SCENE_PUBLISH_ENV] = "1"
    allocations = {"meshes": [], "objects": []}
    for label in FLAGGED:
        ctx._make_display_object(solids[label], f"On_{label}", 0, layers=layers,
                                 allocations=allocations if label == "torus" else None)
    curve = bridge.make_line((0, 0, 0), (1, 1, 1))
    ctx._make_display_object(curve, "On_line", 0, layers=layers)
finally:
    bridge.bmesh_to_object = original
    os.environ.pop(bridge.NATIVE_SCENE_PUBLISH_ENV, None)
check(kernel.master_of(solids["box"]) is None, "fixture: the primitive box has no registered master")
check(off_calls == [f"Off_{label}" for label in FLAGGED],
      f"without the flag the BMesh path publishes: {off_calls}")
check(calls[len(off_calls):] == ["On_box", "On_line"],
      f"with the flag only non-master geometry uses the BMesh path: {calls[len(off_calls):]}")
check([o.name for o in allocations["objects"]] == ["On_torus"]
      and [m.name for m in allocations["meshes"]] == ["On_torus"],
      "a native publication enters the rollback ledger")
for label in FLAGGED:
    off, on = bpy.data.objects[f"Off_{label}"], bpy.data.objects[f"On_{label}"]
    same_publication(f"flag {label}", off, on)
    check([m.name for m in off.data.materials] == [m.name for m in on.data.materials],
          f"flag {label}: layer material")
    check(getattr(off.data, "narwhal_boundary_wires", None)
          == getattr(on.data, "narwhal_boundary_wires", None),
          f"flag {label}: boundary-wire display flag")
finish()
