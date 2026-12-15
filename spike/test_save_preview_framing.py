"""The save-time preview frames its camera from display boxes, not exact OCCT extrema.

MEASURED (a reported 113-object file, 33 exact solids): `file_preview._render` spent 6.6 of
its 9.9 s in `occt_backend.tight_bbox` just to place the thumbnail camera, on the main
thread at the start of every Save. After: 3.2 s. Exact bounds stay the default for every
geometry-facing caller of `library_geometry._bounds`.

Run in Blender: tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
    --python spike/test_save_preview_framing.py
Python is required: it drives the Blender thumbnail orchestration under test.
"""
import os
import sys
import tempfile
from unittest.mock import patch

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
from narwhal3d import bridge, file_preview, kernel, library_geometry  # noqa: E402
from narwhal3d.kernel import occt_backend as ob  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402

failures = []


def check(ok, label, detail=""):
    print(("  ok   " if ok else "  FAIL ") + label + ("" if ok else f" ({detail})"))
    if not ok:
        failures.append(label)


recipe = kernel.recipe_of(bridge.make_cylinder((0, 0, 0), 1, 3))
master = ob.from_recipe(recipe)
proxy = bridge._proxy_from_occt(master)
kernel.register_master(proxy, master)
kernel.record_recipe(proxy, recipe)
model = NarwhalModel()
model.add_object(proxy, "Cyl", 0)

calls = []
original = ob.tight_bbox
with patch.object(ob, "tight_bbox", lambda *a, **k: calls.append(1) or original(*a, **k)):
    with tempfile.TemporaryDirectory() as folder:
        path = file_preview._render(model, folder)
        check(path is not None and os.path.getsize(path) > 0, "the preview renders")
    check(not calls, "the preview camera needs no exact OCCT extrema", len(calls))
    box = library_geometry._bounds(list(model.file.Objects))
    check(len(calls) == 1 and abs(box.Max.Z - 3.0) < 1e-9,
          "geometry callers still get exact bounds", (len(calls), box.Max.Z))

# A document with more exact solids than the old 16-entry display cache: the second
# preview reuses every master's display mesh instead of re-meshing all of them.
many = NarwhalModel()
for i in range(24):
    r = kernel.recipe_of(bridge.make_cylinder((3.0 * i, 0, 0), 1, 2))
    m = ob.from_recipe(r)
    p = bridge._proxy_from_occt(m)
    kernel.register_master(p, m)
    kernel.record_recipe(p, r)
    many.add_object(p, f"C{i}", 0)
with tempfile.TemporaryDirectory() as folder:
    file_preview._render(many, folder)
    before = dict(bridge.DISPLAY_TESS_STATS)
    file_preview._render(many, folder)
meshed = bridge.DISPLAY_TESS_STATS["meshed"] - before["meshed"]
check(meshed == 0, "a second preview re-meshes no exact solid", meshed)

print("FAILED: " + ", ".join(failures) if failures else "all preview framing checks passed")
sys.exit(1 if failures else 0)
