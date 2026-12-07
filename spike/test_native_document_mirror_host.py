"""Stage-1 native document mirror in the real host: mirror equality after every recorded
change and at every publication the model makes.

Python justification: drives Blender, the Python-owned Undo history, registry snapshots
and File3dm replacement, which no Rust test can reach. The mirror's own contracts
(build, digests, compare, plan, drop+rebuild) are covered by native/document_mirror
(cargo test, test_mirror.py and their compiled mutants).

Run (headless only) under the snapshot SDK the mirror admits, as run_tests.sh does: an
installer-made prefix (snapshot-package install) and an app copy whose observer pair was
qualified against it (NARWHAL_MIRROR_TEST_ROOT):
  NARWHAL_DOCUMENT_MIRROR=<qualified _narwhal_document_mirror.so with build.json> \
  NARWHAL_MIRROR_TEST_ROOT=<app copy> NARWHAL_MIRROR_TEST_SDK=<prefix> PYTHONPATH=<prefix>:vendor/occt \
  [NARWHAL_DOCUMENT_ADAPTER=<adapter .so> [NARWHAL_MIRROR_HOST_FAULT=after_insert|compensation]] \
    tools/blender-patched/blender -b --factory-startup --python-use-system-env --python-exit-code 1 \
    --python spike/test_native_document_mirror_host.py
Fault runs require a clean adapter in the sibling build/ directory, as produced by
the registered harness, to prove a native Circle can succeed after the failure.
"""
import gc
import json
import os
import sys
import tempfile
import traceback

ROOT = os.environ.get("NARWHAL_MIRROR_TEST_ROOT") or os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

from narwhal3d import commands, native_command, native_document_adapter  # noqa: E402
from narwhal3d import native_document_mirror as ndm  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402
from narwhal3d.state import app_state as st  # noqa: E402

FAULT = os.environ.get("NARWHAL_MIRROR_HOST_FAULT", "")
ADAPTER = native_document_adapter.configured()
results = []
#: (event, model id, verify result) for EVERY publication the model sent the mirror
published = []
#: mismatch-driven rebuilds the test expects, by why (incremental layers: not implemented)
allowed_rebuild_reports = ("layer ",)


def check(ok, label, detail=""):
    results.append((bool(ok), label, detail))


real_event = ndm.event


def watched_event(model, name):
    real_event(model, name)
    published.append((name, id(model), ndm.verify(model)))


def equal(label, model=None):
    model = model or st.model
    got = ndm.verify(model)
    check(got is None, f"mirror equals the live document after {label}", got)


CYLINDER_ARCHIVE = None


def exact_cylinder(label, model=None):
    # The primitive Brep is authoritative itself, not a master/proxy pair.
    # Python reaches host APIs; archive and analytic measurements stay in the kernels.
    from narwhal3d import kernel
    from narwhal3d.kernel import occt_backend as occt
    import math
    global CYLINDER_ARCHIVE
    model = model or st.model
    objects = [obj for obj in model.file.Objects if obj.Attributes.Name == "Cylinder1"]
    check(len(objects) == 1, f"{label}: the cylinder is still present")
    if len(objects) != 1:
        return
    geometry = objects[0].Geometry
    check(geometry.IsSolid, f"{label}: document cylinder remains airtight")
    check(kernel.face_summary(geometry) == (3, 2)
          and sum(face.UnderlyingSurface().IsCylinder() for face in geometry.Faces) == 1,
          f"{label}: document cylinder is three analytic faces, not facets")
    # SDK Encode includes mutable archive bookkeeping. The qualified observer's
    # canonical witness removes only that bookkeeping, not geometric content.
    from narwhal3d import native_document_observer
    import rhino3dm as r3
    holder = r3.File3dm()
    attributes = r3.ObjectAttributes()
    attributes.Id = "c5c5c5c5-0000-0000-0000-000000000001"
    holder.Objects.AddBrep(geometry, attributes)
    encoded = native_document_observer.load_observer().observe(holder)
    if CYLINDER_ARCHIVE is None:
        CYLINDER_ARCHIVE = encoded
    check(encoded == CYLINDER_ARCHIVE, f"{label}: canonical exact geometry archive is unchanged")
    recipe = kernel.recipe_of(geometry)
    check(recipe is not None, f"{label}: manufacturing recipe survives")
    if recipe is not None:
        shape = occt.from_recipe(recipe)
        check(occt.is_airtight(shape) and occt.face_types(shape) == {"PLANE": 2, "CYLINDER": 1},
              f"{label}: recipe reconstructs the same analytic cylinder")
        check(abs(occt.volume(shape) - 9 * math.pi) < 1e-9,
              f"{label}: exact cylinder volume survives")


def recorded(label):
    """A Python-side edit is published when its Undo record closes (`end_undo`): equality
    must hold IMMEDIATELY, with no further publication, and without a mismatch rebuild."""
    equal(label)
    rebuilds = ndm.status(st.model)["rebuilds"][BEFORE[0]:]
    check(not rebuilds, f"{label} published incrementally", rebuilds)


BEFORE = [0]


def run(name, *lines):
    BEFORE[0] = len(ndm.status(st.model)["rebuilds"])
    st.start_command(name)
    for line in lines:
        st.feed_line(line)
    return st.history[-1]


try:
    ndm.event = watched_event
    check(ndm.configured(), "mirror enabled for this run", os.environ.get(ndm.ENV))
    SDK = os.environ.get("NARWHAL_MIRROR_TEST_SDK")
    if SDK:
        # Run under an installer-made snapshot SDK prefix: prove THIS process imported that
        # module and that the installer's explicit selection marker beside it is honoured.
        import rhino3dm._rhino3dm as sdk_host
        from narwhal3d import native_document_observer as observer
        check(os.path.realpath(sdk_host.__file__).startswith(os.path.realpath(SDK) + os.sep),
              "the snapshot SDK prefix supplied rhino3dm", sdk_host.__file__)
        check(observer._selected_hosts("linux-x86_64") == {"linux-x86_64": observer._SNAPSHOT["module_sha256"]},
              "the snapshot SDK selection marker is honoured")
    # ------------------------------------------------------------ admission
    library = os.path.realpath(os.environ[ndm.ENV])
    receipt = os.path.join(os.path.dirname(library), "build.json")
    pinned = dict(ndm._HOSTS)
    ndm._HOSTS["linux-x86_64"] = "0" * 64
    try:
        ndm.admit(library, receipt)
        refused = None
    except ndm.MirrorUnavailable as exc:
        refused = str(exc)
    finally:
        ndm._HOSTS.clear()
        ndm._HOSTS.update(pinned)
    check(refused == "rhino3dm host is not the pinned qualified build", "an unpinned rhino3dm host is refused",
          refused)
    with tempfile.TemporaryDirectory() as directory:
        evidence = json.load(open(receipt))
        evidence["library_sha256"] = "f" * 64
        forged = os.path.join(directory, "build.json")
        json.dump(evidence, open(forged, "w"))
        try:
            ndm.admit(library, forged)
            refused = None
        except ndm.MirrorUnavailable as exc:
            refused = str(exc)
        check(refused == "mirror library does not match its qualification receipt",
              "a library that is not the receipt's is refused", refused)
        evidence = json.load(open(receipt))
        evidence["checks"]["mutants"] = {}
        json.dump(evidence, open(forged, "w"))
        try:
            ndm.admit(library, forged)
            refused = None
        except ndm.MirrorUnavailable as exc:
            refused = str(exc)
        check(refused == "mirror receipt lacks GREEN controls and RED mutants",
              "a receipt without RED mutants is refused", refused)

    model, ctx = st.model, st.ctx
    # The app model was created at import, before this wrapper: its "new" event is real.
    check(ndm.status(model)["events"].get("new") == 1, "the app's new document built a mirror",
          ndm.status(model))
    equal("startup")
    before = (model.file.Revision, len(model.file.PlugInData))
    model.snapshot()
    ndm.load().records(model.file)
    equal("read-only startup snapshot")
    check((model.file.Revision, len(model.file.PlugInData)) == before == (0, 0),
          "never-saved snapshot leaves revision and RDK userdata untouched")
    if ADAPTER:
        check(os.environ.get("NARWHAL_DOCUMENT_ADAPTER"), "adapter enabled for this run")

    def circle_state():
        # Real host state: diagnostic command text is not the Undo history.
        info = ctx.undo._info()
        import bpy
        return {
            "objects": sorted((str(o.Attributes.Id), str(o.Geometry.Encode()), str(o.Attributes.Encode()))
                              for o in model.file.Objects),
            "display": sorted(o.name for o in bpy.data.objects),
            "undo": (info["undo_count"], info["redo_count"], info["open_record"]),
            "created": {k: list(v) for k, v in commands.selection_state._state.get(model, {}).items()
                        if k in ("created", "batch")},
            "sessions": native_command._lib().nc_session_count(),
        }

    # ------------------------------------- creates (Line and Circle are native adapter edits)
    for name, lines, created in (
            ("Line", ("w0,0,0", "w5,5,0"), "Created Line1"),
            ("Circle", ("w0,0,0", "3"), "Created Circle1 (r=3)"),
            ("Sphere", ("w10,0,0", "2"), "Created Sphere1 (r=2)"),
            ("Box", ("w20,0,0", "w22,3,0", "4"), "Created Box1"),
            ("Cylinder", ("w30,0,0", "1.5", "4"), "Created Cylinder1"),
            ("Curve", ("w0,0,0", "w1,2,0", "w3,1,0", "w5,0,0", ""), "Created Curve1")):
        if FAULT and name in ("Line", "Circle"):
            # Both commands use the shared native create/compensation contract.
            before = len(model.file.Objects)
            circle_before = circle_state() if name == "Circle" else None
            got = run(name, *lines)
            check(got.startswith("Error:"), f"{FAULT} fault {name} reported as an error", got)
            after = len(model.file.Objects)
            check(after == before if FAULT == "after_insert" else after in (before, before + 1),
                  f"document state after the {name} fault", (before, after))
            if FAULT == "compensation":
                model.rebuild_object_registry()
            if name == "Circle":
                circle_after = circle_state()
                check(st.active_command is None and circle_after["sessions"] == circle_before["sessions"] == 0,
                      "Circle fault closes the command and native session", circle_after)
                check(circle_after["undo"] == circle_before["undo"],
                      "Circle fault leaves no partial Undo record", (circle_before, circle_after))
                if FAULT == "after_insert":
                    check("Compensated(" in got and "session resolved FAILED" in got,
                          "Circle reports verified compensation, never success", got)
                    check(circle_after == circle_before,
                          "Circle compensation restores geometry display history and SelLast",
                          (circle_before, circle_after))
                else:
                    check("authority_invalid" in got,
                          "Circle failed compensation reports invalid authority, never claimed repaired", got)
            equal(f"native {name} with the {FAULT} fault")
            continue
        got = run(name, *lines)
        check(got == created, f"{name} created", got)
        recorded(name)
    records = ndm.load().records(ndm._state(model).mirror)
    check(b"Narwhal3D:Recipe" in records and b"ON_Brep" in records,
          "mirror carries the exact breps and their recipes")

    exact_cylinder("created")

    # ----------------------------------------------------- Python-side edits
    ctx.select_by_names(["Sphere1"])
    check(run("Rotate", "w10,0,0", "45") == "Rotated 1 object(s)", "Rotate applied")
    recorded("Rotate")
    ctx.select_by_names(["Box1"])
    check(run("Move", "w0,0,0", "w0,5,0") == "Moved 1 object(s)", "Move of a tagged solid applied")
    recorded("Move (tagged: Python transform path)")
    # With a fault build no Line1 exists; any selected object exercises native Delete.
    ctx.select_by_names(["Curve1" if FAULT else "Line1"])
    if FAULT:
        # The fault build's native Delete fails after deleting; after_insert compensates
        # (re-adds), compensation skips the re-add and invalidates the registry owner.
        try:
            run("Delete")
            raised = None
        except Exception as exc:  # noqa: BLE001 -- a preselected Delete raises from begin
            raised = exc
        check(raised is not None, f"{FAULT} fault Delete raised, not reported as success", st.history[-1])
        ctx.select_by_names([])
        equal(f"native Delete with the {FAULT} fault")
        if FAULT == "compensation":
            model.rebuild_object_registry()
            equal("explicit registry rebuild after a failed compensation")
    else:
        check(run("Delete") == "Deleted 1 object(s)", "Delete applied")
        (equal if ADAPTER else recorded)("Delete")
    ctx.select_by_names([])

    # ------------------------------------------------------------ Undo / Redo
    for command in ("Undo", "Redo", "Undo", "Undo", "Redo"):
        run(command)
        equal(command)
        exact_cylinder(command)
    names = sorted(o.Attributes.Name for o in model.file.Objects)
    if not FAULT:
        check("Line1" in names, "Undo restored the deleted line", names)
        check(model.order_pending(), "an Undo re-add left the table order pending (normalize_order follows)")

    # ----------------------------------------------- native adapter paths
    if ADAPTER and not FAULT:
        applied = run("Point", "w1.25,-2.5,3.75")
        check(applied == "Created Point1", "native Point applied", applied)
        check("adapter" in native_document_adapter._loaded, "the native adapter performed the edit")
        equal("native Point")
        run("Point", "w7,7,7")
        equal("native Point (second)")
        ctx.select_by_names(["Point1"])
        check(run("Move", "w0,0,0", "w1,2,3") == "Moved 1 object(s)", "native Move applied")
        equal("native Move (in place)")
        ctx.select_by_names(["Point2"])
        run("Hide")
        equal("native Hide")
        run("Show")
        equal("native Show")
        ctx.select_by_names(["Point1", "Point2"])
        check(run("Delete") == "Deleted 2 object(s)", "native Delete applied")
        equal("native Delete")
        ctx.select_by_names([])
        run("Undo")
        equal("Undo of native Delete")
        run("Redo")
        equal("Redo of native Delete")
    elif ADAPTER:
        before = len(model.file.Objects)
        got = run("Point", "w9,9,9")
        check(got.startswith("Error:"), f"{FAULT} fault reported as an error, not success", got)
        equal(f"native Point with the {FAULT} fault")
        after = len(model.file.Objects)
        check(after == before if FAULT == "after_insert" else after in (before, before + 1),
              "document state after the fault", (before, after))
        if FAULT == "compensation":
            model.rebuild_object_registry()
            equal("explicit registry rebuild after the second failed compensation")

    # ---------------------------------------------------------- save / reload
    events = dict(ndm.status(model)["events"])
    moved = model.normalize_order()          # save normalizes first (model.save)
    if not FAULT:
        check(moved > 0, "the Undo re-add left table order to normalize", moved)
    if moved:
        check(ndm.status(model)["events"].get("normalize_order", 0) == events.get("normalize_order", 0) + 1,
              "order normalization published to the mirror", ndm.status(model)["events"])
    equal("normalize_order")
    with tempfile.TemporaryDirectory() as directory:
        path = os.path.join(directory, "mirror.3dm")
        check(model.save(path), "save")
        equal("save (normalize_order)")
        exact_cylinder("saved")
        loaded = NarwhalModel.load(path)
        check(ndm.status(loaded)["events"].get("replaced") == 1, "a loaded document built its own mirror",
              ndm.status(loaded))
        equal("load", loaded)
        exact_cylinder("reloaded", loaded)
        loaded.snapshot()
        equal("snapshot of the loaded document", loaded)
        check(sorted(o.Attributes.Name for o in loaded.file.Objects)
              == sorted(o.Attributes.Name for o in model.file.Objects), "reload kept every object")

    # ------------------------------------------- layers and File3dm replacement
    import rhino3dm as r3
    layer = r3.Layer()
    layer.Name = "Mirror"
    model.file.Layers.Add(layer)
    model.snapshot()
    equal("a new layer (rebuilt: incremental layers not implemented)")
    replaced = ndm.status(model)["events"].get("backing_replaced", 0)
    ok, message = model.delete_layer(len(model.file.Layers) - 1)
    check(ok, "delete an empty layer (round-trips the File3dm)", message)
    check(ndm.status(model)["events"].get("backing_replaced", 0) == replaced + 1,
          "the replaced File3dm rebuilt the mirror", ndm.status(model)["events"])
    equal("layer delete (File3dm replaced)")
    # MEASURED: Sphere succeeds above under both global native-create fault builds.
    # Use that Python path here; centre/radius Circle is now a native create.
    name, lines = ("Sphere", ("w0,0,5", "1")) if FAULT else ("Line", ("w0,0,5", "w1,1,5"))
    check(run(name, *lines).startswith(f"Created {name}"), "edits continue after replacement")
    recorded(f"{name} after replacement")

    # ---------------------- a mirror failure never breaks the user's edit, never claims equality
    module = ndm.load()

    class Broken:
        def __getattr__(self, name):
            if name == "publish":
                def publish(*_args, **_kwargs):
                    raise RuntimeError("injected mirror failure")
                return publish
            return getattr(module, name)
    real_load = ndm.load
    ndm.load = lambda: Broken()
    try:
        got = run("Sphere", "w50,0,0", "1")
    finally:
        ndm.load = real_load
    check(got.startswith("Created Sphere"), "the edit succeeded despite the mirror failure", got)
    status = ndm.status(model)
    check(not status["available"] and "injected mirror failure" in (status["dropped"] or ""),
          "the mirror was dropped and the reason recorded", status)
    check(ndm.verify(model) is not None and ndm.verify(model).startswith("mirror unavailable"),
          "an absent mirror never reports equality", ndm.verify(model))
    recovery_name, recovery_lines = (("Sphere", ("w0,0,9", "1")) if FAULT
                                     else ("Line", ("w0,0,9", "w1,1,9")))
    got = run(recovery_name, *recovery_lines)
    check(got.startswith(f"Created {recovery_name}"), "the recovery edit itself succeeded", got)
    model.snapshot()
    check(ndm.status(model)["available"], "the next publication rebuilt the mirror")
    equal("recovery after a dropped mirror")

    if FAULT:
        # Switch only the test's adapter binding, not production code or installed artifacts.
        fault_path = os.environ[native_document_adapter.ENV]
        clean_path = os.path.join(os.path.dirname(os.path.dirname(fault_path)),
                                  "build", "_narwhal_document_adapter.so")
        fault_binding = dict(native_document_adapter._loaded)
        native_document_adapter._loaded.clear()
        os.environ[native_document_adapter.ENV] = clean_path
        try:
            before = len(model.file.Objects)
            undo_before = ctx.undo._info()["undo_count"]
            got = run("Circle", "w70,0,0", "2")
            check(got.startswith("Created Circle") and len(model.file.Objects) == before + 1,
                  "a clean native Circle succeeds after the fault", got)
            check(native_document_adapter._loaded.get("key", (None,))[0] == clean_path,
                  "the recovery Circle used the clean native adapter")
            check(ctx.undo._info()["undo_count"] == undo_before + 1,
                  "clean Circle creates exactly one Undo record")
            check(native_command._lib().nc_session_count() == 0 and st.active_command is None,
                  "clean Circle leaves no command or native session")
            equal("clean native Circle after the fault")
        finally:
            os.environ[native_document_adapter.ENV] = fault_path
            native_document_adapter._loaded.clear()
            native_document_adapter._loaded.update(fault_binding)

    # ------------------------------------------------- every publication, every hook
    gc.collect()
    failures = [(name, got) for name, _model, got in published if got is not None
                and not (got.startswith("mirror unavailable:") and "injected mirror failure" in got)]
    check(not failures, f"mirror equal at every one of {len(published)} publications", failures[:5])
    kinds = {name for name, _model, _got in published}
    expected = ({"snapshot", "restore", "backing_replaced", "record_end", "saved"} | ({"normalize_order"} if not FAULT else set()) | ({"native_edit"} if ADAPTER else set())
                | ({"rebuild"} if FAULT == "compensation" else set()))
    check(expected <= kinds, "every hook published to the mirror", sorted(kinds))
    checks = ndm.status(model)["checks"]
    check(checks.get("witness", 0) > 0, "registry publications used their committed NWOBS witness", checks)
    rebuilds = ndm.status(model)["rebuilds"]
    unexpected = [r for r in rebuilds if not r[1].startswith(allowed_rebuild_reports)]
    check(not unexpected, "no mismatch-driven rebuild except layer-table changes", rebuilds)
    check(any(r[1].startswith("layer ") for r in rebuilds), "the layer change was a measured rebuild", rebuilds)
except Exception:  # noqa: BLE001
    results.append((False, "unexpected exception", traceback.format_exc()))

try:
    summary = ndm.status(st.model)
    print("mirror status:", {"events": summary["events"], "rebuilds": summary["rebuilds"],
                             "publications": len(published)})
except Exception:  # noqa: BLE001
    pass
failed = [r for r in results if not r[0]]
for ok, label, detail in results:
    print(("ok   " if ok else "FAIL ") + label + ("" if ok or not detail else f": {detail}"))
mode = f"adapter+{FAULT}" if FAULT else ("adapter" if ADAPTER else "python")
print(f"\n{len(results) - len(failed)}/{len(results)} native document mirror host checks passed ({mode})")
sys.exit(1 if failed else 0)
