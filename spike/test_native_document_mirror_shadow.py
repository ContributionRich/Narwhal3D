"""Stage-2 native save shadow and stage-4 native writer (docs/NATIVE_DOCUMENT_RUNTIME_PLAN.md).

S2: every save is also written by the native writer IN A SEPARATE PROCESS and compared
record for record; the result is one local ledger line (plus a diagnostic naming table,
record and field for a mismatch). The app only copies the saved file: a crash, hang or
refusal of the native writer never reaches the app process or the user's file.
S4 (`document_writer = native`): the verified native file becomes the saved document;
anything else is a named, visible refusal and that save keeps rhino3dm's file.

Python justification: this drives the Python-owned save paths (model.save, the `.narwhal`
staging and its background half) of a live rhino3dm document; the native writer, reader,
record extraction (C++) and record diff/ledger tools (Rust) are tested in their crates.

The APP side runs with the runtime's stock rhino3dm, as the holder's app does; only the job
process gets the snapshot SDK the mirror is qualified against:
  NARWHAL_DOCUMENT_MIRROR=<qualified _narwhal_document_mirror.so with build.json> \\
  NARWHAL_DOCUMENT_MIRROR_SDK=<snapshot SDK prefix> NARWHAL_DOCUMENT_CORE=<narwhal-document-core> \\
  PYTHONPATH=vendor/occt <python3.13> -B spike/test_native_document_mirror_shadow.py
"""
import glob
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

ROOT = os.environ.get("NARWHAL_MIRROR_TEST_ROOT") or os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

import rhino3dm as r3  # noqa: E402

from narwhal3d import bridge, kernel, narwhal_document, native_document  # noqa: E402
from narwhal3d.kernel import occt_backend  # noqa: E402
from narwhal3d import native_document_mirror as ndm  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402

LIBRARY = os.environ.get(ndm.ENV)
SDK = os.environ.get(ndm.SDK_ENV)
SECRET = ("Secret layer name", "Secret object name", "secret user value")
FAULT = "NARWHAL_MIRROR_JOB_FAULT"
APPLICATION_PROCESS = ndm._application_process


def sha(path):
    with open(path, "rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def scratch_left():
    return glob.glob(os.path.join(tempfile.gettempdir(), f"{ndm._SHADOW_PREFIX}{os.getpid()}-*"))


def png(path, width=48, height=32):
    import struct
    import zlib
    rows = b"".join(b"\0" + b"".join(bytes(((x * 9) % 256, (y * 7) % 256, 90)) for x in range(width))
                    for y in range(height))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    with open(path, "wb") as stream:
        stream.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def unmirrorable_document(folder):
    """A document the mirror refuses by name at build: past its object row limit. (Large
    embedded files and objects are carried now; MEASURED in owner documents: a 41 MB image,
    a 375 MB mesh.)"""
    f = r3.File3dm()
    for i in range(100_001):
        f.Objects.AddPoint(float(i), 0.0, 0.0)
    return f


def stop_jobs_on_cleanup(test):
    """Record every bounded job the converter supervisor launches during `test`, and on
    cleanup (which runs even when an assertion failed) kill each still-running
    supervisor's process group and its job's own group, then reap the supervisor. A
    mutant that unbounds the job would otherwise leave both running for its timeout."""
    import signal
    import types
    from narwhal3d import converter_process
    launched = []

    def run(command, *, check=False, capture_output=False, text=False, errors=None, timeout=None):
        proc = subprocess.Popen(command, stdout=subprocess.PIPE if capture_output else None,
                                stderr=subprocess.PIPE if capture_output else None,
                                text=text, errors=errors, start_new_session=True)
        launched.append(proc)
        try:
            out, err = proc.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.communicate()
            raise
        done = subprocess.CompletedProcess(command, proc.returncode, out, err)
        if check:
            done.check_returncode()
        return done

    shim = types.SimpleNamespace(**{k: getattr(subprocess, k) for k in dir(subprocess)
                                    if not k.startswith("__")})
    shim.run = run
    patcher = mock.patch.object(converter_process, "subprocess", shim)
    patcher.start()

    def stop():
        patcher.stop()
        for proc in launched:
            if proc.poll() is not None:
                continue
            children = []
            for task in glob.glob(f"/proc/{proc.pid}/task/*/children"):
                try:
                    children += [int(c) for c in Path(task).read_text().split()]
                except OSError:
                    pass
            for pid in children:
                try:
                    os.killpg(os.getpgid(pid), signal.SIGKILL)
                except (ProcessLookupError, PermissionError):
                    pass
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.wait()
    test.addCleanup(stop)


class Base(unittest.TestCase):
    def setUp(self):
        self.assertTrue(LIBRARY and SDK, "set NARWHAL_DOCUMENT_MIRROR and NARWHAL_DOCUMENT_MIRROR_SDK")
        self.dir = tempfile.mkdtemp(prefix="narwhal-shadow-test-")
        self.data = os.path.join(self.dir, "data")
        env = {"NARWHAL3D_DATA_DIR": self.data, "NARWHAL3D_SETTINGS_FILE": os.path.join(self.dir, "prefs.json"),
               ndm.TIMEOUT_ENV: "30", ndm.ENV: LIBRARY, ndm.SDK_ENV: SDK}
        patcher = mock.patch.dict(os.environ, env)
        patcher.start()
        for name in (ndm.SHADOW_ENV, ndm.WRITER_ENV, FAULT):
            os.environ.pop(name, None)
        self.addCleanup(patcher.stop)
        # These cases model saves in the interactive application process, where the shadow
        # defaults on; test_default_off_outside_the_application uses the real check.
        application = mock.patch.object(ndm, "_application_process", return_value=True)
        application.start()
        self.addCleanup(application.stop)
        self.addCleanup(shutil.rmtree, self.dir, True)
        self.addCleanup(lambda: self.assertTrue(ndm.shadow_wait(120)))
        ndm._said.clear()
        ndm.take_notices()
        with ndm._SHADOW_LOCK:
            ndm._shadow_counts.clear()
        from narwhal3d import preferences
        preferences.reset_cache()

    def path(self, name):
        return os.path.join(self.dir, name)

    def model(self, exact=True):
        model = NarwhalModel()
        layer = r3.Layer()
        layer.Name = SECRET[0]
        index = model.file.Layers.Add(layer)
        attributes = r3.ObjectAttributes()
        attributes.Name, attributes.LayerIndex = SECRET[1], index
        attributes.SetUserString("Note", SECRET[2])
        model.file.Objects.AddCurve(r3.Circle(r3.Point3d(0, 0, 0), 2).ToNurbsCurve(), attributes)
        model.file.Objects.AddBrep(bridge.make_cylinder((5, 0, 0), 1, 3))   # analytic, 3 faces
        if exact:
            box = bridge.make_box((0, 0, 0), (4, 4, 0), 4)                  # exact OCCT master:
            kernel.register_master(box, occt_backend.from_recipe({"kind": "box", "dx": 4, "dy": 4, "dz": 4}))     # .narwhal staging writes
            box.SetUserString(kernel.DOCUMENT_FORM_KEY, "exact")            # its digest binding
            model.file.Objects.AddBrep(box)
        return model

    def ledger(self):
        self.assertTrue(ndm.shadow_wait(120), "native job did not finish")
        try:
            with open(os.path.join(self.data, "mirror-shadow", "ledger.tsv"), encoding="utf-8") as stream:
                return [line.rstrip("\n").split("\t") for line in stream]
        except FileNotFoundError:
            return []

    def outcomes(self):
        return [(row[2], row[3]) for row in self.ledger()]

    def diagnostics(self):
        return sorted(glob.glob(os.path.join(self.data, "mirror-shadow", "*.json")))

    def assert_private(self):
        folder = os.path.join(self.data, "mirror-shadow")
        for name in os.listdir(folder):
            with open(os.path.join(folder, name), encoding="utf-8") as stream:
                text = stream.read()
            for private in SECRET + (self.dir, "doc.3dm", "project.narwhal"):
                self.assertNotIn(private, text, f"{name} holds kinds, tables, ids, fields and digests only")

    def saved_without_shadow(self, model, path):
        with mock.patch.dict(os.environ, {ndm.SHADOW_ENV: "0"}):
            self.assertTrue(model.save(path))
        with open(path, "rb") as stream:
            return stream.read()

    def core(self, *args):
        return subprocess.run([os.environ["NARWHAL_DOCUMENT_CORE"], *args], capture_output=True, text=True,
                              timeout=60)


class Shadow(Base):
    def test_textured_material_save_is_compared_for_its_own_path(self):
        """A material texture is archived with a path relative to the saved file's folder.
        The job writes its native copy in a scratch folder, so it must write it FOR the
        save's path, or the compare reports every textured material (MEASURED on a real
        save: 538 RenderMaterial archives)."""
        model = self.model(exact=False)
        os.makedirs(self.path("textures"))
        with open(self.path("textures/tex.png"), "wb") as stream:
            stream.write(b"\x89PNG fixture")
        material = r3.Material()
        material.Name = "Textured"
        texture = r3.Texture()
        texture.FileName = self.path("textures/tex.png")
        material.SetBitmapTexture(texture)
        model.file.Materials.Add(material)
        os.makedirs(self.path("a/b"))
        self.assertTrue(model.save(self.path("a/b/textured.3dm")))
        saved = r3.File3dm.Read(self.path("a/b/textured.3dm"))
        reference = saved.Materials[0].GetBitmapTexture().FileReference()
        self.assertEqual(reference.FullPath, texture.FileName)
        self.assertEqual(reference.RelativePath, "../../textures/tex.png")
        self.assertTrue(ndm.shadow_wait(120))
        self.assertEqual(self.outcomes(), [("shadow", "matched")])

    def test_matching_saves_are_compared_out_of_process(self):
        model = self.model()
        self.assertTrue(model.save(self.path("first.3dm")))         # never-saved: stamps revision
        self.assertTrue(ndm.shadow_wait(120))                         # else a newer save supersedes
        self.assertTrue(model.save(self.path("second.3dm")))
        self.assertTrue(ndm.shadow_wait(120))
        self.assertTrue(narwhal_document.save_model(model, self.path("project.narwhal")))
        self.assertEqual(self.outcomes(), [("shadow", "matched")] * 3)
        rows = self.ledger()
        self.assertTrue(all(len(row) == 14 and row[0] == "NWSH1" for row in rows), rows)
        self.assertEqual({row[6] for row in rows}, {ndm._sha(LIBRARY)}, "the qualified library compared them")
        self.assertEqual(self.diagnostics(), [])
        self.assertEqual(scratch_left(), [], "job scratch removed after each compare")
        self.assertNotIn(ndm._MODULE, sys.modules, "the native writer never loads in the app process")
        self.assertEqual(model.last_save_warnings, [], "no notice from a headless save")
        print(f"app-side capture: {ndm.shadow_status()['capture_seconds'] * 1e3:.2f} ms (last save)")

    def test_imported_names_are_compared_as_written(self):
        source = r3.File3dm()
        for x in (0, 3):
            source.Objects.AddCurve(r3.Circle(r3.Point3d(x, 0, 0), 1).ToNurbsCurve())
        self.assertTrue(source.Write(self.path("imported.3dm"), 8))
        model = NarwhalModel.load(self.path("imported.3dm"))
        self.assertTrue(all(obj.Attributes.Name for obj in model.file.Objects), "app names assigned")
        self.assertTrue(model.save(self.path("resaved.3dm")))
        self.assertEqual([obj.Attributes.Name for obj in r3.File3dm.Read(self.path("resaved.3dm")).Objects],
                         ["", ""], "the file keeps its own names")
        self.assertEqual(self.outcomes(), [("shadow", "matched")])

    def test_a_preview_is_part_of_the_compared_file(self):
        model = self.model(exact=False)
        png(self.path("capture.png"))
        with mock.patch("narwhal3d.file_preview.attach",
                        lambda doc, _m: native_document.embed_preview(doc, self.path("capture.png"))):
            self.assertTrue(model.save(self.path("doc.3dm")))
        self.assertEqual(self.core("thumbnail", self.path("doc.3dm"), self.path("t.png"), "32").returncode, 0)
        self.assertEqual(self.outcomes(), [("shadow", "matched")])

    # ------------------------------------------------------------ mismatch, crash, hang
    def test_mismatch_names_table_record_and_field_and_save_is_unchanged(self):
        model = self.model()
        with mock.patch.dict(os.environ, {FAULT: "corrupt:compare"}):
            self.assertTrue(model.save(self.path("doc.3dm")))
            with open(self.path("doc.3dm"), "rb") as stream:
                shadowed = stream.read()
            self.assertEqual(self.outcomes(), [("shadow", "mismatch")])
        self.assertEqual(shadowed, self.saved_without_shadow(model, self.path("doc.3dm")),
                         "the real save is byte-identical to a save without the shadow")
        first = str(next(iter(model.file.Objects)).Attributes.Id)
        row = self.ledger()[0]
        self.assertEqual((row[4], row[9], row[13]), ("compare", "1", f"object {first} name,attributes"))
        [record] = self.diagnostics()
        self.assertEqual(row[11], os.path.basename(record))
        with open(record) as stream:
            body = json.load(stream)
        self.assertEqual((body["format"], body["outcome"], body["differences_total"]),
                         ("narwhal-mirror-save-shadow-2", "mismatch", 1))
        [difference] = body["differences"]
        self.assertEqual((difference["table"], difference["id"], difference["fields"]), ("object", first, ["name", "attributes"]))
        self.assertEqual((len(difference["native"]), len(difference["rhino3dm"])), (64, 64))
        self.assert_private()
        self.assertEqual(scratch_left(), [])

    def test_native_crash_never_reaches_the_app_or_the_save(self):
        model = self.model()
        with mock.patch.dict(os.environ, {FAULT: "crash:write"}):
            self.assertTrue(model.save(self.path("doc.3dm")))
            with open(self.path("doc.3dm"), "rb") as stream:
                shadowed = stream.read()
            [row] = self.ledger()
        self.assertEqual((row[3], row[4]), ("failed", "write"), row)
        self.assertIn("SIGSEGV", row[12])
        self.assertEqual(shadowed, self.saved_without_shadow(model, self.path("doc.3dm")))
        self.assertTrue(model.save(self.path("doc.3dm")), "the app process carries on")
        self.assertEqual(self.outcomes()[-1], ("shadow", "matched"))
        self.assertEqual(scratch_left(), [])

    def test_native_hang_is_bounded_and_never_delays_the_save(self):
        stop_jobs_on_cleanup(self)   # registered first: runs even if an assertion fails
        model = self.model()
        with mock.patch.dict(os.environ, {FAULT: "hang:build", ndm.TIMEOUT_ENV: "4"}):
            began = time.monotonic()
            self.assertTrue(model.save(self.path("doc.3dm")))
            saved = time.monotonic() - began
            self.assertLess(saved, 2.0, "the save never waits for the job")
            self.assertTrue(ndm.shadow_wait(60), "the hung job is stopped")
            waited = time.monotonic() - began
        [row] = self.ledger()
        self.assertEqual((row[3], row[4]), ("timed_out", "build"), row)
        self.assertLess(waited, 30, "stopped near its time limit")
        self.assertGreaterEqual(float(row[10]), 4.0)
        print(f"hung job: save returned in {saved:.2f} s; job stopped after {float(row[10]):.1f} s")

    def test_a_newer_save_supersedes_one_not_yet_compared(self):
        model = self.model(exact=False)
        with mock.patch.dict(os.environ, {FAULT: "hang:build", ndm.TIMEOUT_ENV: "3"}):
            for name in ("a.3dm", "b.3dm", "c.3dm"):
                self.assertTrue(model.save(self.path(name)))
            outcomes = sorted(row[3] for row in self.ledger())
        self.assertEqual(outcomes, ["superseded", "timed_out", "timed_out"])

    def test_refusal_and_missing_library_are_recorded_not_raised(self):
        f = unmirrorable_document(self.dir)         # past the mirror's object row limit
        self.assertTrue(f.Write(self.path("large.3dm"), 8))
        ndm.shadow_capture(self.path("large.3dm"), 8)
        self.assertEqual([(r[3], r[4], r[12]) for r in self.ledger()],
                         [("refused", "build", "RuntimeError: mirror row limit")])
        model = self.model(exact=False)
        with mock.patch.dict(os.environ, {ndm.ENV: self.path("missing.so")}):
            self.assertTrue(model.save(self.path("doc.3dm")))
            self.assertTrue(model.save(self.path("doc.3dm")))
        rows = self.ledger()
        self.assertEqual([(r[3], r[4]) for r in rows[1:]], [("unavailable", "setup")], "once per process")
        self.assertEqual(ndm.shadow_status()["unavailable_saves"], 2)

    def test_an_unqualified_library_is_refused_in_the_job(self):
        lib = self.path("lib")
        os.mkdir(lib)
        shutil.copy(LIBRARY, lib)
        with open(os.path.join(os.path.dirname(LIBRARY), "build.json")) as stream:
            receipt = json.load(stream)
        receipt["checks"]["mutants"] = {}
        with open(os.path.join(lib, "build.json"), "w") as stream:
            json.dump(receipt, stream)
        with mock.patch.dict(os.environ, {ndm.ENV: os.path.join(lib, os.path.basename(LIBRARY))}):
            self.assertTrue(self.model(exact=False).save(self.path("doc.3dm")))
            [row] = self.ledger()
        self.assertEqual((row[3], row[4]), ("unavailable", "load"))
        self.assertIn("lacks GREEN controls and RED mutants", row[12])

    def test_on_by_default_preference_off_and_environment_override(self):
        model = self.model(exact=False)
        self.assertTrue(ndm.shadow_enabled(), "on by default")
        from narwhal3d import preferences
        preferences.update({"document_save_shadow": False})
        self.assertTrue(model.save(self.path("off.3dm")))
        self.assertEqual(self.ledger(), [], "the preference turns it off")
        with mock.patch.dict(os.environ, {ndm.SHADOW_ENV: "1"}):
            self.assertTrue(model.save(self.path("forced.3dm")))
        self.assertEqual(self.outcomes(), [("shadow", "matched")], "the environment overrides it")
        preferences.update({"document_save_shadow": True})
        with mock.patch.dict(os.environ, {ndm.SHADOW_ENV: "0"}):
            self.assertTrue(model.save(self.path("env-off.3dm")))
        self.assertEqual(len(self.ledger()), 1)

    def test_default_off_outside_the_application(self):
        """Test, probe and subprocess saves stay out of the ledger unless NARWHAL_DOCUMENT_SHADOW=1."""
        import types
        markers = (ndm.STARTUP_MARKER_ENV, ndm.STARTUP_PROTOCOL_ENV)
        model = self.model(exact=False)
        with mock.patch.object(ndm, "_application_process", APPLICATION_PROCESS):
            self.assertFalse(ndm._application_process(), "a plain Python test process is not the app")
            self.assertFalse(ndm.shadow_enabled(), "off by default outside the app")
            self.assertTrue(model.save(self.path("test.3dm")))
            self.assertEqual(self.ledger(), [], "a test save is not evidence")
            self.assertFalse(os.path.exists(os.path.join(self.data, "mirror-shadow")))
            with mock.patch.dict(os.environ, {ndm.SHADOW_ENV: "1"}):
                self.assertTrue(model.save(self.path("forced.3dm")))
            self.assertEqual(self.outcomes(), [("shadow", "matched")], "an explicit =1 still turns it on")
            app = types.SimpleNamespace(app=types.SimpleNamespace(background=False))
            gui = {ndm.STARTUP_MARKER_ENV: f"1:{os.getpid()}", ndm.STARTUP_PROTOCOL_ENV: "1"}
            with mock.patch.dict(sys.modules, {"bpy": app}), mock.patch.dict(os.environ, gui):
                self.assertTrue(ndm._application_process(), "launcher-started GUI runtime process")
                self.assertTrue(ndm.shadow_enabled(), "on by default in the app")
                with mock.patch.dict(os.environ, {ndm.SHADOW_ENV: "0"}):
                    self.assertFalse(ndm.shadow_enabled(), "an explicit =0 still turns it off")
                with mock.patch.dict(os.environ, {ndm.STARTUP_MARKER_ENV: f"1:{os.getpid() + 1}"}):
                    self.assertFalse(ndm._application_process(), "a marker inherited from another process")
                for name in markers:
                    with mock.patch.dict(os.environ):
                        os.environ.pop(name)
                        self.assertFalse(ndm._application_process(), f"no {name}")
                app.app.background = True
                self.assertFalse(ndm._application_process(), "a background (-b) runtime")
                self.assertFalse(ndm.shadow_enabled())
            with mock.patch.dict(os.environ, gui):
                self.assertFalse(ndm._application_process(), "markers without a runtime (subprocess)")

    def test_interactive_session_gets_one_visible_notice(self):
        model = self.model()
        with mock.patch.object(ndm, "_interactive", return_value=True):
            for attempt in range(2):
                self.assertTrue(narwhal_document.save_model(model, self.path("project.narwhal")))
                notes = list(model.last_save_warnings)
                self.assertTrue(ndm.shadow_wait(120))
                if attempt == 0:
                    self.assertEqual(len(notes), 1, notes)
                    self.assertIn("native save check on", notes[0])
                    self.assertIn("document_save_shadow = false", notes[0])
                else:
                    self.assertEqual(notes, [], "once per session")
            self.assertEqual(self.ledger()[0][5], "1", "an application-window save is marked as evidence")

    def test_summary_and_evaluation_commands_read_the_ledger(self):
        model = self.model(exact=False)
        self.assertTrue(model.save(self.path("doc.3dm")))
        with mock.patch.dict(os.environ, {FAULT: "corrupt:compare"}):
            self.assertTrue(model.save(self.path("doc.3dm")))
            self.ledger()
        folder = os.path.join(self.data, "mirror-shadow")
        summary = self.core("shadow-summary", folder)
        self.assertEqual(summary.returncode, 0, summary.stderr)
        self.assertIn("saves compared: 2 (0 from the application window); equal: 1; mismatched: 1", summary.stdout)
        self.assertIn(" name,attributes", summary.stdout)
        evaluation = self.core("shadow-evaluate", folder)
        self.assertEqual(evaluation.returncode, 3, evaluation.stdout)
        self.assertIn("S4 ledger criteria: NOT MET", evaluation.stdout)


class NativeWriter(Base):
    def setUp(self):
        super().setUp()
        from narwhal3d import preferences
        preferences.update({"document_writer": "native"})
        self.inputs, self.reports = [], []
        real_scratch, real_job = ndm._scratch, ndm._run_job

        def scratch(path):
            folder = real_scratch(path)
            self.inputs.append(sha(folder / "rhino3dm.3dm"))
            return folder

        def job(*args):
            result = real_job(*args)
            self.reports.append(result[3])
            return result
        for name, value in (("_scratch", scratch), ("_run_job", job)):
            patcher = mock.patch.object(ndm, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def saved(self, model, fault=None):
        target = self.path("project.narwhal")
        with mock.patch.dict(os.environ, {FAULT: fault} if fault else {}):
            try:
                self.assertTrue(narwhal_document.save_model(model, target))
            except narwhal_document.NarwhalDocumentError as exc:
                self.fail(f"the save failed: {exc}")
        members = {member: digest for digest, _size, member in native_document.inspect(target)}
        return members["document.3dm"], list(model.last_save_warnings)

    def test_native_writer_writes_the_saved_document(self):
        model = self.model()
        png(self.path("capture.png"))
        with mock.patch("narwhal3d.file_preview.attach",
                        lambda doc, _m: native_document.embed_preview(doc, self.path("capture.png"))):
            member, notes = self.saved(model)
        self.assertEqual(notes, [])
        self.assertEqual(self.outcomes(), [("write", "written")], "no separate shadow in native mode")
        self.assertEqual(member, self.reports[0]["sha256"], "the saved document IS the verified native file")
        loaded = narwhal_document.load_model(self.path("project.narwhal"))
        self.assertEqual(sorted(str(o.Attributes.Id) for o in loaded.file.Objects),
                         sorted(str(o.Attributes.Id) for o in model.file.Objects))
        unpacked = self.path("unpacked")
        native_document.unpack(self.path("project.narwhal"), unpacked)
        self.assertEqual(self.core("thumbnail", os.path.join(unpacked, "document.3dm"),
                                   self.path("t.png"), "32").returncode, 0, "the preview survives")
        self.assertEqual(scratch_left(), [])
        self.assertNotIn(ndm._MODULE, sys.modules)

    def assert_refused(self, fault, stage, words):
        model = self.model()
        member, notes = self.saved(model, fault)
        self.assertEqual(len(notes), 1, f"one visible refusal note: {notes}")
        self.assertEqual(member, self.inputs[-1], "the save keeps rhino3dm's own file")
        [note] = notes
        self.assertIn("the native document writer refused this save", note)
        self.assertIn(f"at {stage}: ", note)
        self.assertIn(words, note)
        self.assertIn("it was written by rhino3dm", note)
        row = self.ledger()[-1]
        self.assertEqual((row[2], row[4]), ("write", stage), row)
        self.assertEqual(len(narwhal_document.load_model(self.path("project.narwhal")).file.Objects), 3)
        self.assert_private()
        return row

    def assert_failed_after_the_save(self, fault, stage, outcome):
        """S4: the full check runs after the save. A failure there must still be loud: a
        ledger line, a note on the next save, and rhino3dm's own file of that save kept."""
        model = self.model()
        member, notes = self.saved(model, fault)
        self.assertEqual(notes, [], "the blocking write succeeded")
        self.assertEqual(member, self.reports[0]["sha256"], "the save used the native file")
        self.assertTrue(ndm.shadow_wait(120))
        rows = self.ledger()
        self.assertEqual(len(rows), 1, "one ledger line for the save, written by its check")
        row = rows[-1]
        self.assertEqual((row[2], row[3], row[4]), ("write", outcome, stage), row)
        kept = glob.glob(os.path.join(self.data, "mirror-shadow", "kept", "*.3dm"))
        self.assertEqual(len(kept), 1, "the last good file is kept")
        self.assertEqual(sha(kept[0]), self.inputs[-1], "kept: rhino3dm's own file of that save")
        warnings = [n for n in ndm.take_notices() if "check of an earlier save reported" in n]
        self.assertEqual(len(warnings), 1, "a visible warning")
        self.assertIn(kept[0], warnings[0])
        self.assertEqual(scratch_left(), [])
        return row

    def test_a_corrupted_record_after_the_save_is_reported_and_the_last_good_file_kept(self):
        row = self.assert_failed_after_the_save("corrupt:compare", "compare", "mismatch")
        self.assertTrue(row[13].endswith(" name,attributes"), row)

    def test_the_rhino3dm_read_back_after_the_save_is_reported(self):
        self.assert_failed_after_the_save("corrupt:verify", "verify", "refused")

    def test_a_file_changed_after_the_write_is_refused(self):
        self.assert_refused("corrupt:report", "handover", "changed after it was written")

    def test_a_native_crash_falls_back_visibly(self):
        self.assertEqual(self.assert_refused("crash:write", "write", "SIGSEGV")[3], "failed")

    def test_a_short_native_file_is_refused_before_the_save_uses_it(self):
        self.assertEqual(self.assert_refused("truncate:readback", "readback", "objects")[3], "refused")

    def test_an_uncarried_record_type_is_refused_by_name(self):
        folder = self.path("staged")
        os.mkdir(folder)
        f = unmirrorable_document(folder)
        self.assertTrue(f.Write(os.path.join(folder, "document.3dm"), 8))
        before = sha(os.path.join(folder, "document.3dm"))
        staged = mock.Mock(root=Path(folder), notes=[])
        narwhal_document._native_document_writer(staged)
        self.assertEqual(sha(os.path.join(folder, "document.3dm")), before, "rhino3dm's file is kept")
        self.assertEqual(len(staged.notes), 1, staged.notes)
        [note] = staged.notes
        self.assertIn("RuntimeError: mirror row limit", note)
        self.assertEqual(os.listdir(folder), ["document.3dm"], "no native file left in the save")

    def test_the_job_reads_and_extracts_each_file_once(self):
        """MEASURED: a 52 MB document took 74 s in write mode, 54 s of it re-reading the same
        5 files 12 times and re-extracting their records and digests."""
        from narwhal3d import mirror_job
        calls = []

        class Module:
            def read(self, path):
                calls.append(("read", path))
                return object()

            def records(self, model):
                calls.append(("records", model))
                return b"r"

            def digests(self, model):
                calls.append(("digests", model))
                return [("k", "id", "d")]

            def write(self, mirror, path, *args):
                calls.append(("write", path))

        module = mirror_job._OnceEach(Module())
        first = module.read("a.3dm")
        self.assertIs(module.read("a.3dm"), first)
        for _ in range(3):
            module.records(module.read("a.3dm"))
            module.digests(module.read("a.3dm"))
        self.assertEqual([c[0] for c in calls], ["read", "records", "digests"])
        module.write(None, "a.3dm", "archive")
        self.assertIsNot(module.read("a.3dm"), first, "a file this job rewrote is read again")
        module.records(module.read("a.3dm"))
        self.assertEqual([c[0] for c in calls], ["read", "records", "digests", "write", "read", "records"])
        foreign = object()                                  # e.g. a rhino3dm document
        module.digests(foreign)
        module.digests(foreign)
        self.assertEqual([c[0] for c in calls][-1:], ["digests"], "a document read elsewhere is extracted once too")
        self.assertEqual(len(calls), 7)

    def test_writer_setting_reverts_with_one_preference(self):
        from narwhal3d import preferences
        preferences.update({"document_writer": "rhino3dm"})
        model = self.model()
        member, _notes = self.saved(model)
        self.assertEqual(self.outcomes(), [("shadow", "matched")], "rhino3dm writes; the shadow compares")
        self.assertEqual(member, self.inputs[0])
        with mock.patch.dict(os.environ, {ndm.WRITER_ENV: "native"}):
            self.saved(model)
        self.assertEqual(self.outcomes()[-1], ("write", "written"), "the environment overrides it")


if __name__ == "__main__":
    started = time.monotonic()
    result = unittest.main(exit=False, verbosity=2).result
    print(f"shadow suite: {result.testsRun} tests, {len(result.failures) + len(result.errors)} failed, "
          f"{time.monotonic() - started:.1f} s")
    sys.exit(0 if result.wasSuccessful() else 1)
