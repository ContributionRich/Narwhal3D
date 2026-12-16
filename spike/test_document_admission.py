"""Exact admission receipts speed unchanged saves without trusting file-supplied claims.

Blender suite, real isolated worker. All geometry is synthetic and all targets temporary.
"""
import contextlib
import json
import os
from pathlib import Path
import sys
import tempfile
from unittest.mock import patch

import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from narwhal3d import bridge, document_admission as admission, kernel  # noqa: E402
from narwhal3d import narwhal_document as document, native_document  # noqa: E402
from narwhal3d.kernel import occt_backend as occt  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402


def check(condition, label, detail=None):
    assert condition, (label, detail) if detail is not None else label
    print("PASS:", label, flush=True)


reports = []
original_run = document.converter_process.run


def observed_run(*args, **kwargs):
    result = original_run(*args, **kwargs)
    for line in result.stdout.splitlines():
        if line.startswith("NARWHAL-DOCUMENT-WORKER "):
            reports.append(json.loads(line.split(" ", 1)[1]))
    return result


def drilled(x):
    box = bridge.make_box((0, 0, 0), (10, 10, 0), 10)
    cylinder = bridge.make_cylinder((x, 5, -1), 1, 12)
    return bridge.boolean_brep(box, cylinder, "DIFFERENCE")


# BH-0017: receipts persist in the data folder; keep this suite's store private.
data_folder = tempfile.TemporaryDirectory(prefix="narwhal-admission-data-")
os.environ["NARWHAL3D_DATA_DIR"] = data_folder.name
admission._receipts.clear()
admission._persisted_loaded = False


def new_process():
    """What a fresh app process holds before its first Open: nothing in memory."""
    admission._receipts.clear()
    admission._persisted_loaded = False


first, changed = drilled(3), drilled(7)
master = kernel.master_of(first)
changed_master = kernel.master_of(changed)
check(master is not None and occt.is_airtight(master), "fixture has an exact airtight master")
model = NarwhalModel()
object_id, _attributes = model.add_object(first, "Drilled", 0)

with tempfile.TemporaryDirectory(prefix="narwhal-admission-test-") as folder, \
        patch.object(document.converter_process, "run", side_effect=observed_run):
    root = Path(folder)
    target = root / "safe.narwhal"
    document.save_model(model, target)
    check(reports[-1].get("reused") == 0, "the first save performs full exact admission")
    check(0 < len(admission._receipts) <= admission.MAX_RECEIPTS,
          "only completed worker admission issues bounded process-local receipts")
    model.add_object(r3.LineCurve(r3.Point3d(20, 0, 0), r3.Point3d(30, 0, 0)), "New curve", 0)
    document.save_model(model, target)
    check(reports[-1].get("reused") == 1,
          "editing another curve reuses the unchanged exact master/proxy pair")
    previous = target.read_bytes()
    original = next(o.Geometry.Duplicate() for o in model.file.Objects
                    if str(o.Attributes.Id) == object_id)
    for name, value in original.GetUserStrings():
        changed.SetUserString(name, value)
    kernel.register_master(changed, master)
    check(occt.tight_bbox(changed_master) == occt.tight_bbox(master),
          "adversarial proxy retains the exact master's bounds")
    check(abs(occt.volume(changed_master) - occt.volume(master)) < 1e-10,
          "adversarial proxy retains the exact master's volume")
    check(model.replace_geometry(object_id, changed), "attack preserves the document object UUID")
    # OURS (owner policy): Save is never blocked. The substituted display proxy is NOT
    # admitted -- it is re-derived from the exact master, then the archive is validated.
    attacked = bridge.brep_data(changed)
    document.save_model(model, target)
    saved_proxy = next(o.Geometry for o in model.file.Objects if str(o.Attributes.Id) == object_id)
    check(any("display copy rebuilt" in note for note in model.last_save_warnings)
          and bridge.brep_data(saved_proxy) != attacked,
          "changed proxy with the old master cannot reuse admission; it is rebuilt from the master")
    check(target.read_bytes() != previous, "the repaired document still saves")
    check(model.replace_geometry(object_id, original), "restore the original geometry")
    document.save_model(model, target)
    check(reports[-1].get("reused") == 1, "a failed candidate cannot poison valid receipts")

    tolerance = model.file.Settings.ModelAbsoluteTolerance
    model.file.Settings.ModelAbsoluteTolerance = tolerance * 2
    document.save_model(model, target)
    check(reports[-1].get("reused") == 0, "document tolerance changes force full admission")
    model.file.Settings.ModelAbsoluteTolerance = tolerance
    document.save_model(model, target)
    check(reports[-1].get("reused") == 1, "the exact original admission inputs remain reusable")

    # Ambient hint files are never authority: holding this document's OWN valid tokens,
    # with no trusted receipt in the process or the data folder, Open still validates fully.
    planted = root / "planted-hints.json"
    planted.write_text(json.dumps(list(admission._receipts)))
    new_process()
    with patch.object(admission, "load_persisted", lambda: None), \
            patch.dict(os.environ, {admission.ENVIRONMENT: str(planted)}):
        candidate = document.load_model(target)
    check(candidate.object_count() == 2 and reports[-1].get("reused") == 0,
          "Open never trusts an ambient admission-hint file, even one holding valid tokens")

    # BH-0017: a NEW process reuses the authenticated receipts this installation issued.
    store = Path(data_folder.name) / admission.STORE
    key_file = Path(data_folder.name) / admission.STORE_KEY
    check(store.is_file() and key_file.stat().st_size == 32
          and (key_file.stat().st_mode & 0o077) == 0 and (store.stat().st_mode & 0o077) == 0,
          "completed admission persists a private, keyed receipt store")
    new_process()
    scopes = []
    real_context = occt.document_bounds_context

    @contextlib.contextmanager
    def observed_context():
        with real_context() as state:
            scopes.append(state)
            yield state
    with patch.object(occt, "document_bounds_context", observed_context):
        candidate = document.load_model(target)
    check(candidate.object_count() == 2 and reports[-1].get("reused") == 1,
          "a fresh process reuses this installation's persisted receipt for an unchanged master")
    check(scopes and scopes[-1]["hits"] > 0,
          "the reused receipt carries its exact bounds, so hydration does not re-measure")
    pristine = store.read_bytes()

    # Any edit to the store, a store under another installation's key, or a changed
    # decoder contract is ignored: the master is fully validated again.
    body = json.loads(pristine)
    token = body["receipts"]["tokens"][0]
    body["receipts"]["tokens"].append("0" * 64)
    store.write_bytes(json.dumps(body).encode())
    new_process()
    document.load_model(target)
    check(reports[-1].get("reused") == 0, "an edited receipt store is ignored")
    store.write_bytes(pristine)
    real_key = key_file.read_bytes()
    key_file.write_bytes(bytes(32))
    new_process()
    document.load_model(target)
    check(reports[-1].get("reused") == 0, "a store authenticated by another key is ignored")
    key_file.write_bytes(real_key)
    store.write_bytes(pristine)
    real_contract = admission.contract
    with patch.object(admission, "contract", lambda: "changed:" + real_contract()):
        new_process()
        document.load_model(target)
    check(reports[-1].get("reused") == 0, "a store from another runtime contract is ignored")
    store.write_bytes(pristine)
    forged = json.loads(pristine)
    forged["receipts"]["facts"][token] = [[row[0], [[-9.0] * 3, [9.0] * 3]]
                                          for row in forged["receipts"]["facts"][token]]
    store.write_bytes(json.dumps(forged).encode())
    new_process()
    document.load_model(target)
    check(reports[-1].get("reused") == 0, "forged stored bounds facts invalidate the store")

    # A modified project (same object, different exact master) is fully validated even
    # though the store still holds a valid receipt for the original.
    store.write_bytes(pristine)
    modified = root / "modified.narwhal"
    shifted = drilled(5)
    for name, value in original.GetUserStrings():
        if name != kernel.MASTER_KEY:
            shifted.SetUserString(name, value)
    check(model.replace_geometry(object_id, shifted), "modify the exact object in place")
    with patch.object(admission, "_persist", lambda: None):
        document.save_model(model, modified)
    check(model.replace_geometry(object_id, original), "restore the original geometry again")
    new_process()
    document.load_model(modified)
    check(reports[-1].get("reused") == 0, "a modified master is fully validated despite a stored receipt")
    new_process()
    document.load_model(target)
    check(reports[-1].get("reused") == 1, "the unchanged original still reuses its stored receipt")
    payload = root / "unpacked"
    native_document.unpack(target, payload)
    check(not any(p.name == admission.OUTPUT or "receipt" in p.name for p in payload.rglob("*")),
          "trusted receipts are never packed into a project")

    original_command = document._worker_command
    script = root / "different-decoder.py"
    script.write_text("import sys\nsys.path.insert(0, " + repr(str(ROOT)) + ")\n"
                      "from narwhal3d import document_worker, document_admission\n"
                      "original = document_admission.contract\n"
                      "document_admission.contract = lambda: 'changed:' + original()\n"
                      "document_worker.main()\n")
    def changed_decoder(extracted):
        argv = list(original_command(extracted))
        argv[argv.index("--") - 1] = str(script)
        return tuple(argv)
    with patch.object(document, "_worker_command", side_effect=changed_decoder):
        document.save_model(model, target)
    check(reports[-1].get("reused") == 0, "a changed decoder identity cannot reuse prior facts")

    # Exact distance constructors already compute their result: do not Perform twice.
    import OCP.BRepExtrema as extrema
    real_distance = extrema.BRepExtrema_DistShapeShape
    repeats = []
    class Distance:
        def __init__(self, *args):
            self.query = real_distance(*args)
        def IsDone(self):
            return self.query.IsDone()
        def Value(self):
            return self.query.Value()
        def Perform(self):
            repeats.append(True)
            return self.query.Perform()
    with patch.object(extrema, "BRepExtrema_DistShapeShape", Distance):
        bounds = occt._exact_bounds(occt.from_recipe({"kind": "sphere", "radius": 2}), [-2] * 3, [2] * 3)
    check(not repeats and all(abs(abs(v) - 2) < 1e-8 for side in bounds for v in side),
          "exact bound queries retain their result without duplicate native Perform calls")

# BH-0017: the worker validates pending masters in parallel shard processes. Shards run
# the identical per-record proofs; the worker alone publishes. Same output as serial, and
# a refusal found inside a shard refuses the whole Open.
import contextlib  # noqa: E402
import io  # noqa: E402
import resource  # noqa: E402
from narwhal3d import document_worker as worker  # noqa: E402

shard_model = NarwhalModel()
for x in (2, 4, 6, 8):
    shard_model.add_object(drilled(x), f"Drilled {x}", 0)
with tempfile.TemporaryDirectory(prefix="narwhal-shards-test-") as folder:
    root = Path(folder)
    target = root / "shards.narwhal"
    document.save_model(shard_model, target)

    def validate(cores):
        payload = root / f"payload-{cores}"
        native_document.unpack(target, payload)
        out = io.StringIO()
        with patch.object(sys, "argv", ["worker", "--", str(payload)]), \
                patch.object(resource, "setrlimit"), \
                patch.object(worker.document_admission, "read_hints", return_value={}), \
                patch.object(worker.os, "cpu_count", return_value=cores), \
                contextlib.redirect_stdout(out):
            worker.main()
        report = json.loads(next(line for line in out.getvalue().splitlines()
                                 if line.startswith("NARWHAL-DOCUMENT-WORKER ")).split(" ", 1)[1])
        validated = payload / "validated"
        files = {p.name: p.read_bytes() for p in validated.iterdir()
                 if p.name not in ("document.3dm", occt._DOCUMENT_BOUNDS_FILE)}
        facts = json.loads((validated / occt._DOCUMENT_BOUNDS_FILE).read_bytes())["facts"]
        return report, files, sorted(json.dumps(row, sort_keys=True) for row in facts), payload

    serial, serial_files, serial_facts, _ = validate(1)
    sharded, sharded_files, sharded_facts, sharded_root = validate(16)
    check(serial["count"] == sharded["count"] == 4 and serial["reused"] == sharded["reused"] == 0,
          "serial and sharded workers both fully validate every master")
    check(sharded.get("shards") == 4 and not serial.get("shards"),
          "16 cores shard the validation; 1 core keeps it serial")
    check(sorted(p.name for p in sharded_root.iterdir()) == sorted(p.name for p in (root / "payload-1").iterdir()),
          "shard scratch is removed before the worker reports (Save packs this folder)")
    check(serial_files == sharded_files,
          "sharded validation publishes byte-identical masters, receipts and recipe identities")
    check(serial_facts == sharded_facts and serial_facts,
          "sharded validation publishes the same exact bounds facts")

    payload = root / "tampered"
    native_document.unpack(target, payload)
    manifest = json.loads((payload / "manifest.json").read_text())
    victim = manifest["masters"][-1]
    other = bytes(occt.shape_to_bytes(kernel.master_of(drilled(1)), triangles=False))
    (payload / victim["member"]).write_bytes(other)
    import hashlib  # noqa: E402
    victim["sha256"] = hashlib.sha256(other).hexdigest()
    (payload / "manifest.json").write_text(json.dumps(manifest))
    tampered = root / "tampered.narwhal"
    native_document.pack(payload, tampered)
    admission._receipts.clear()
    with patch.object(admission, "load_persisted", lambda: None):
        try:
            document.load_model(tampered)
        except document.NarwhalDocumentError as exc:
            refusal = str(exc)
        else:
            refusal = None
    check(refusal is not None and victim["object_id"] in refusal,
          "a master that fails its proofs inside a shard refuses the whole Open", refusal)
    collected = root / "collected"
    native_document.unpack(tampered, collected)
    try:
        document._validate_in_worker(collected, len(manifest["masters"]), collect_errors=True)
    except document.NarwhalDocumentError as exc:
        errors = getattr(exc, "errors", [])
    else:
        errors = None
    check(errors and all(victim["object_id"] in error and "summary changed" in error for error in errors),
          "Save's collected refusals keep a shard's exact reason for the refused object", errors)

admission._receipts.clear()
for i in range(admission.MAX_RECEIPTS + 10):
    admission._receipts[f"{i:064x}"] = None
# The public insertion path enforces the bound, including after an overfull prior state.
with tempfile.TemporaryDirectory() as folder:
    output = Path(folder)
    admission.publish(output, ["f" * 64])
    admission.remember(output)
check(len(admission._receipts) == admission.MAX_RECEIPTS, "receipt retention remains bounded")
admission._receipts.clear()

# MEASURED on Windows 11 / CPython 3.13: os.stat() and os.fstat() of one unchanged DLL
# disagree on st_ctime_ns (~67 ms), so every packaged Save refused with "runtime binary
# changed before hashing". Windows compares the real ChangeTime separately and leaves
# st_ctime out of the stamp; POSIX st_ctime is a change time and still counts.
from types import SimpleNamespace  # noqa: E402
stat_view = SimpleNamespace(st_dev=1, st_ino=2, st_size=3, st_mtime_ns=4, st_ctime_ns=5)
fstat_view = SimpleNamespace(st_dev=1, st_ino=2, st_size=3, st_mtime_ns=4, st_ctime_ns=6)
with patch.object(admission.sys, "platform", "win32"):
    check(admission._stamp(stat_view) == admission._stamp(fstat_view),
          "Windows: a stat/fstat st_ctime disagreement is not a binary change")
    check(admission._stamp(stat_view) != admission._stamp(SimpleNamespace(**dict(vars(stat_view), st_mtime_ns=9))),
          "Windows: a modification time change is still a binary change")
with patch.object(admission.sys, "platform", "linux"):
    check(admission._stamp(stat_view) != admission._stamp(fstat_view),
          "POSIX: st_ctime (metadata change time) still guards the cache")
