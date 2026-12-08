"""Stage-2 native save shadow: every rhino3dm save of a mirrored document is also written by
the native writer and compared record for record (the mirror's own `records` compare);
a mismatch or refusal is logged and recorded as one diagnostic, and the real save is
byte-identical to a save without the shadow.

Python justification: the shadow hooks the Python-owned save paths (model.save and the
`.narwhal` staging) of a live rhino3dm document; the build, write, read and record compare
it drives are native (native/document_mirror) and tested there.

Run under the snapshot SDK the mirror admits, with an app root whose observer pair is
qualified against it (as run_tests.sh does for the mirror host suites):
  NARWHAL_DOCUMENT_MIRROR=<qualified _narwhal_document_mirror.so with build.json> \
  NARWHAL_MIRROR_TEST_ROOT=<app copy> PYTHONPATH=<snapshot SDK prefix>:vendor/occt \
    <python3.13> -B spike/test_native_document_mirror_shadow.py
"""
import glob
import json
import os
import shutil
import sys
import tempfile
import threading
import time
import unittest

ROOT = os.environ.get("NARWHAL_MIRROR_TEST_ROOT") or os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

import rhino3dm as r3  # noqa: E402

from narwhal3d import bridge, kernel, narwhal_document  # noqa: E402
from narwhal3d.kernel import occt_backend  # noqa: E402
from narwhal3d import native_document_mirror as ndm  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402

LIBRARY = os.environ.get(ndm.ENV)
SECRET = ("Secret layer name", "Secret object name", "secret user value")
INJECTED = "5a5a5a5a-0000-4000-8000-000000000001"


def scratch_left():
    return glob.glob(os.path.join(tempfile.gettempdir(), f"{ndm._SHADOW_PREFIX}{os.getpid()}-*"))


class Shadow(unittest.TestCase):
    def setUp(self):
        self.assertTrue(LIBRARY, "set NARWHAL_DOCUMENT_MIRROR to a qualified mirror library")
        os.environ[ndm.ENV] = LIBRARY
        self.dir = tempfile.mkdtemp(prefix="narwhal-shadow-test-")
        self.data = os.path.join(self.dir, "data")
        os.environ["NARWHAL3D_DATA_DIR"] = self.data
        ndm._shadow_fault = None

    def tearDown(self):
        ndm._shadow_fault = None
        os.environ[ndm.ENV] = LIBRARY
        self.assertTrue(ndm.shadow_wait(60))
        shutil.rmtree(self.dir, ignore_errors=True)

    def path(self, name):
        return os.path.join(self.dir, name)

    def model(self):
        model = NarwhalModel()
        layer = r3.Layer()
        layer.Name = SECRET[0]
        index = model.file.Layers.Add(layer)
        attributes = r3.ObjectAttributes()
        attributes.Name, attributes.LayerIndex = SECRET[1], index
        attributes.SetUserString("Note", SECRET[2])
        model.file.Objects.AddCurve(r3.Circle(r3.Point3d(0, 0, 0), 2).ToNurbsCurve(), attributes)
        model.file.Objects.AddBrep(bridge.make_cylinder((5, 0, 0), 1, 3))   # analytic, 3 faces
        exact = bridge.make_box((0, 0, 0), (4, 4, 0), 4)                    # exact OCCT master:
        kernel.register_master(exact, occt_backend.make_box(4, 4, 4))       # .narwhal staging writes
        exact.SetUserString(kernel.DOCUMENT_FORM_KEY, "exact")              # its digest binding
        model.file.Objects.AddBrep(exact)
        return model

    def shadow(self, model):
        self.assertTrue(ndm.shadow_wait(60), "shadow compare did not finish")
        return ndm.status(model)["shadow"]

    def records(self):
        return sorted(glob.glob(os.path.join(self.data, "mirror-shadow", "*.json")))

    def saved_without_shadow(self, model, path):
        """The same save with the mirror off, to the same path (the file name is written)."""
        os.environ.pop(ndm.ENV)
        try:
            self.assertTrue(model.save(path))
        finally:
            os.environ[ndm.ENV] = LIBRARY
        with open(path, "rb") as stream:
            return stream.read()

    # ------------------------------------------------------------------ matching saves
    def test_matching_saves_record_nothing(self):
        model = self.model()
        self.assertTrue(model.save(self.path("first.3dm")))         # never-saved: stamps revision
        self.assertTrue(model.save(self.path("second.3dm")))
        staged = narwhal_document._stage(model, self.path("project.narwhal"))
        staged.cleanup()
        shadow = self.shadow(model)
        self.assertEqual((shadow.get("captured"), shadow.get("matched")), (3, 3), shadow)
        for outcome in ("mismatch", "refused", "failed", "superseded"):
            self.assertNotIn(outcome, shadow)
        self.assertEqual(self.records(), [])
        self.assertEqual(scratch_left(), [], "shadow scratch removed after each compare")
        print(f"capture on the main thread: {shadow['capture_seconds'] * 1e3:.1f} ms (last save)")

    def test_imported_names_are_compared_as_written(self):
        """An imported file's unnamed objects get app names; the file keeps its own (blank)
        names. The native copy must be of the document AS WRITTEN, or every renamed object
        would be a false mismatch."""
        source = r3.File3dm()
        for x in (0, 3):
            source.Objects.AddCurve(r3.Circle(r3.Point3d(x, 0, 0), 1).ToNurbsCurve())
        self.assertTrue(source.Write(self.path("imported.3dm"), 8))
        model = NarwhalModel.load(self.path("imported.3dm"))
        self.assertTrue(all(obj.Attributes.Name for obj in model.file.Objects), "app names assigned")
        self.assertTrue(model.save(self.path("resaved.3dm")))
        self.assertEqual([obj.Attributes.Name for obj in r3.File3dm.Read(self.path("resaved.3dm")).Objects],
                         ["", ""], "the file keeps its own names")
        shadow = self.shadow(model)
        self.assertEqual(shadow.get("matched"), 1, shadow)
        self.assertEqual(self.records(), [])

    # ------------------------------------------------------------ mismatch and refusal
    def test_forced_mismatch_is_recorded_and_save_unchanged(self):
        model = self.model()
        self.assertTrue(model.save(self.path("doc.3dm")))
        self.assertEqual(self.shadow(model).get("matched"), 1)

        def tamper(native_path):          # the native side gains one object
            doc = r3.File3dm.Read(native_path)
            attributes = r3.ObjectAttributes()
            attributes.Id = INJECTED
            doc.Objects.AddCurve(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(1, 1, 1)), attributes)
            assert doc.Write(native_path, 8)
        ndm._shadow_fault = tamper
        self.assertTrue(model.save(self.path("doc.3dm")))
        with open(self.path("doc.3dm"), "rb") as stream:
            shadowed = stream.read()
        shadow = self.shadow(model)
        ndm._shadow_fault = None
        self.assertEqual((shadow.get("captured"), shadow.get("matched"), shadow.get("mismatch")), (2, 1, 1), shadow)
        self.assertEqual(shadowed, self.saved_without_shadow(model, self.path("doc.3dm")),
                         "the real save is byte-identical to a save without the shadow")
        records = self.records()
        self.assertEqual(len(records), 1)
        self.assertEqual(shadow.get("last_record"), records[0])
        with open(records[0]) as stream:
            text = stream.read()
        record = json.loads(text)
        self.assertEqual((record["format"], record["outcome"], record["stage"]),
                         (ndm.SHADOW_RECORD_FORMAT, "mismatch", "compare"))
        injected = [row for row in record["differences"] if row["id"] == INJECTED]
        self.assertEqual(len(injected), 1, record["differences"])
        self.assertEqual((injected[0]["kind"], injected[0]["rhino3dm"]), ("object", None))
        self.assertEqual(len(injected[0]["native"]), 64)
        self.assertEqual(record["records"]["native"], record["records"]["rhino3dm"] + 1)
        for private in SECRET + (self.dir, "doc.3dm"):
            self.assertNotIn(private, text, "a diagnostic holds record kinds, ids and digests only")
        self.assertEqual(scratch_left(), [])

    def test_native_refusal_is_recorded_and_save_unchanged(self):
        model = self.model()
        self.assertTrue(model.save(self.path("doc.3dm")))

        def truncate(native_path):        # the native file no longer reads
            with open(native_path, "r+b") as stream:
                stream.truncate(64)
        ndm._shadow_fault = truncate
        self.assertTrue(model.save(self.path("doc.3dm")))
        with open(self.path("doc.3dm"), "rb") as stream:
            shadowed = stream.read()
        shadow = self.shadow(model)
        ndm._shadow_fault = None
        self.assertEqual((shadow.get("matched"), shadow.get("refused")), (1, 1), shadow)
        self.assertEqual(shadowed, self.saved_without_shadow(model, self.path("doc.3dm")))
        records = self.records()
        self.assertEqual(len(records), 1)
        with open(records[0]) as stream:
            record = json.load(stream)
        self.assertEqual((record["outcome"], record["stage"]), ("refused", "read"))
        self.assertIn("native read failed", record["reason"])
        self.assertEqual(scratch_left(), [])

    def test_document_the_mirror_refuses_never_fails_the_save(self):
        """A build-time refusal (the mirror's own message for a document it does not carry)
        never fails the real save and is recorded. Simulated at the build call: MEASURED, the
        real refusing document (a render light) is already refused by the document observer's
        snapshot before any save reaches the writer."""
        model = self.model()
        real = ndm.load

        class Refusing:
            def __getattr__(self, name):
                return getattr(real(), name)

            @staticmethod
            def build(_file):
                raise RuntimeError("render lights are not mirrored yet")
        ndm.load = Refusing
        try:
            self.assertTrue(model.save(self.path("refused.3dm")))
        finally:
            ndm.load = real
        shadow = self.shadow(model)
        self.assertEqual((shadow.get("captured"), shadow.get("refused")), (None, 1), shadow)
        self.assertEqual(len(r3.File3dm.Read(self.path("refused.3dm")).Objects), 3)
        with open(self.records()[0]) as stream:
            record = json.load(stream)
        self.assertEqual((record["outcome"], record["stage"]), ("refused", "build"))
        self.assertEqual(scratch_left(), [])

    # ------------------------------------------------------------------- mirror off
    def test_mirror_off_never_runs_the_shadow(self):
        model = self.model()
        os.environ.pop(ndm.ENV)
        calls = []
        real = ndm.shadow_save
        ndm.shadow_save = lambda *args: calls.append(args)
        threads = {thread.name for thread in threading.enumerate()}
        try:
            self.assertTrue(model.save(self.path("off.3dm")))
            narwhal_document._stage(model, self.path("off.narwhal")).cleanup()
        finally:
            ndm.shadow_save = real
            os.environ[ndm.ENV] = LIBRARY
        self.assertEqual(calls, [])
        self.assertEqual(ndm.status(model)["shadow"], {})
        self.assertEqual(self.records(), [])
        if "narwhal-mirror-shadow" not in threads:
            self.assertNotIn("narwhal-mirror-shadow", {thread.name for thread in threading.enumerate()})


if __name__ == "__main__":
    started = time.monotonic()
    result = unittest.main(exit=False, verbosity=2).result
    print(f"shadow suite: {result.testsRun} tests, {len(result.failures) + len(result.errors)} failed, "
          f"{time.monotonic() - started:.1f} s")
    sys.exit(0 if result.wasSuccessful() else 1)
