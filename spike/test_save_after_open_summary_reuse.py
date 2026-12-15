"""The first Save after Open reuses Open's own master measurements (user report: "saving has a
noticeable delay when it starts").

MEASURED on a reported 113-object file (33 exact solids): Save's main-thread staging
re-measured every master -- validity, face types, closure, volume and the exact
`tight_bbox` -- 8.0 s, although Open had just measured the same shapes in this process.
Open now seeds Save's summary cache under Save's own key (this process's contract plus
the digest of the bytes Save serializes), so the first Save measures nothing again, and
Save computes its runtime contract once rather than once per master.

Run in Blender: tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
    --python spike/test_save_after_open_summary_reuse.py
Assertions are call counts and record equality, not wall-clock budgets. Python is
required: it drives the Python save/open orchestration under test.
"""
import os
from pathlib import Path
import sys
import tempfile
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from narwhal3d import bridge, kernel, narwhal_document as doc  # noqa: E402
from narwhal3d.kernel import occt_backend as ob  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402

failures = []


def check(ok, label, detail=""):
    print(("  ok   " if ok else "  FAIL ") + label + ("" if ok else f" ({detail})"))
    if not ok:
        failures.append(label)


def solid(source):
    recipe = kernel.recipe_of(source)
    master = ob.from_recipe(recipe)
    proxy = bridge._proxy_from_occt(master)
    kernel.register_master(proxy, master)
    kernel.record_recipe(proxy, recipe)
    return proxy


def counting(module, name, counter):
    original = getattr(module, name)

    def wrapped(*args, **kwargs):
        counter[name] = counter.get(name, 0) + 1
        return original(*args, **kwargs)
    return patch.object(module, name, wrapped)


with tempfile.TemporaryDirectory() as folder:
    model = NarwhalModel()
    model.add_object(solid(bridge.make_cylinder((0, 0, 0), 1, 3)), "A", 0)
    model.add_object(solid(bridge.make_box((4, 0, 0), (6, 2, 0), 2)), "B", 0)
    path = os.path.join(folder, "reuse.narwhal")
    check(doc.save_model(model, path), "the scene saves")

    doc._shape_summaries.clear()             # a fresh process: nothing measured yet
    opened = doc.load_model(path)
    doc.commit_masters(opened)

    calls = {}
    with counting(ob, "tight_bbox", calls), counting(ob, "is_valid", calls), \
            counting(doc, "_shape_summary_contract", calls):
        staged = doc._stage(opened, os.path.join(folder, "again.narwhal"))
    try:
        check(calls.get("tight_bbox", 0) == 0 and calls.get("is_valid", 0) == 0,
              "the first Save after Open re-measures no master", calls)
        check(calls.get("_shape_summary_contract", 0) <= 1,
              "Save computes its runtime contract once, not per master", calls)
        import json
        records = json.loads((staged.root / "manifest.json").read_text())["masters"]
        objects = {doc._object_uuid(o): o for o in opened.file.Objects}
        same = True
        for record in records:
            o = objects[record["object_id"]]
            fresh = doc._shape_record(o, kernel.master_of(o.Geometry),
                                      record["member"], record["sha256"])
            for key in ("wrapper_type", "shape_enum", "airtight", "face_types", "volume"):
                same &= fresh[key] == record[key]
            same &= max(abs(a - b) for a, b in zip(fresh["bounds"], record["bounds"])) <= 1e-9
        check(len(records) == 2 and same,
              "reused summaries equal a fresh measurement of every master", records)
        doc._validate_and_pack(staged)
        check(os.path.getsize(staged.target) > 0, "the reused-summary save validates and packs")
    finally:
        staged.cleanup()

    # A master changed after Open misses the cache (key is the serialized bytes).
    moved = next(iter(opened.file.Objects))
    bridge.transform_geometry(moved.Geometry, __import__("rhino3dm").Transform.Translation(1, 0, 0))
    calls.clear()
    with counting(ob, "is_valid", calls):
        staged = doc._stage(opened, os.path.join(folder, "moved.narwhal"))
    staged.cleanup()
    check(calls.get("is_valid", 0) >= 1, "a master changed after Open is measured afresh", calls)

print("FAILED: " + ", ".join(failures) if failures else "all save-after-open reuse checks passed")
sys.exit(1 if failures else 0)
