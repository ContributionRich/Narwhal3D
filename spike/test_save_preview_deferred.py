"""A Save never waits for its preview, and the late preview never costs the saved file.

MEASURED before (real window, 133 / 238 objects): 75-85 % of every Save was the preview
render inside it. The render now runs while the app is idle (`file_preview.schedule`).

Run in Blender: tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
    --python spike/test_save_preview_deferred.py
Python is required: it drives the Blender render, rhino3dm documents and the app's timers.
"""
import ast
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
import rhino3dm as r3  # noqa: E402
from narwhal3d import bridge, file_commands, file_preview, filedialog  # noqa: E402
from narwhal3d import library_geometry, native_document, narwhal_document, save_queue  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402
from narwhal3d.state import app_state  # noqa: E402


class DeferredPreviewTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="narwhal late preview ")
        self.callbacks, self.idle, self.rendered = [], True, []
        render = bridge.render_still
        for patcher in (
                patch.dict(os.environ, NARWHAL3D_DATA_DIR=os.path.join(self.tmp, "data")),
                patch.object(file_preview, "_displayed", lambda m: m is app_state.model),
                patch.object(bridge, "render_still",
                             lambda scene: self.rendered.append(1) or render(scene))):
            patcher.start()
            self.addCleanup(patcher.stop)
        filedialog.set_backend(None)
        save_queue.install(self.callbacks.append)
        file_preview.install(self.callbacks.append, lambda: self.idle)
        self.model = NarwhalModel()
        app_state.set_model(self.model)
        app_state.doc_path = None
        for x in (0, 10):
            self.model.add_object(bridge.make_box((x, 0, 0), (x + 4, 4, 0), 3.0), f"Box{x}", 0)
        self.core = str(native_document.require("file-preview-prepare-v1"))

    def tearDown(self):
        file_preview.uninstall()
        save_queue.uninstall()
        shutil.rmtree(self.tmp, ignore_errors=True)

    def path(self, name):
        return os.path.join(self.tmp, name)

    def tick(self):
        for fn in list(self.callbacks):
            if fn() is None:
                self.callbacks.remove(fn)
        time.sleep(0.002)

    def pump(self, until=lambda: False, timeout=60):
        end = time.monotonic() + timeout
        while self.callbacks and not until():
            self.assertLess(time.monotonic(), end, "never settled")
            self.tick()

    def picture(self, path):
        """The embedded preview as PNG bytes, or None."""
        out = self.path("picture.png")
        done = subprocess.run((self.core, "thumbnail", path, out, "256"), capture_output=True)
        return Path(out).read_bytes() if done.returncode == 0 else None

    def direct_picture(self):
        """What a Save that renders at once embeds for the current document."""
        path = self.path("direct.3dm")
        self.assertTrue(self.model.file.Write(path, 8))
        self.assertTrue(file_preview.attach(path, self.model))
        return self.picture(path)

    def leftovers(self):
        return [n for n in os.listdir(self.tmp) if n.endswith(".tmp")]

    def pending(self):
        return next(iter(file_preview._jobs.values()))

    def written(self, path):
        """Advance `path`'s pending preview until only the swap into place is left."""
        self.pump(lambda: self.pending().thread is not None)
        self.pending().thread.join()
        self.assertIsNotNone(self.pending().output)

    # -- the save itself --------------------------------------------------------------
    def test_save_returns_a_complete_file_before_any_rendering(self):
        path = self.path("a.3dm")
        self.assertTrue(self.model.save(path))
        self.assertEqual(self.rendered, [], "Save waited for its preview")
        self.assertIsNone(self.picture(path))
        saved = Path(path).read_bytes()
        self.assertEqual(len(r3.File3dm.Read(path).Objects), 2)
        self.pump()
        self.assertEqual(self.picture(path), self.direct_picture())
        self.assertEqual(len(r3.File3dm.Read(path).Objects), 2)
        self.assertNotEqual(Path(path).read_bytes(), saved)
        self.assertEqual(self.leftovers(), [])

    def test_project_save_gets_its_preview_after_it_finished(self):
        path = self.path("a.narwhal")
        ok, message = file_commands.write_document(path, background=True)
        self.assertTrue(ok, message)
        self.pump(lambda: not save_queue.busy())
        self.assertEqual(app_state.history[-1], f"Saved {path}")
        self.assertEqual(self.rendered, [])
        self.assertEqual(narwhal_document.load_model(path).object_count(), 2)
        self.pump()
        self.assertEqual(self.picture(path), self.direct_picture())
        self.assertEqual(narwhal_document.load_model(path).object_count(), 2)

    def test_copies_are_previewed_at_their_final_path(self):
        exported = self.path("export.3dm")
        self.assertTrue(file_commands.write_document(exported)[0])
        app_state.doc_path = self.path("part.3dm")
        message, _done = file_commands.IncrementalSaveCmd().begin(app_state.ctx)
        self.assertIn("saved copy", message)
        self.assertEqual(self.rendered, [])
        self.pump()
        copies = [n for n in os.listdir(self.tmp) if n.startswith("part")]
        self.assertEqual(len(copies), 1)
        self.assertIsNotNone(self.picture(exported))
        self.assertIsNotNone(self.picture(self.path(copies[0])))
        self.assertEqual(self.leftovers(), [])

    # -- when ------------------------------------------------------------------------
    def test_nothing_is_drawn_while_the_user_interacts(self):
        self.idle = False
        self.model.save(self.path("a.3dm"))
        for _ in range(20):
            self.tick()
        self.assertIsNone(self.pending().steps)
        self.idle = True
        self.pump()
        self.assertEqual(len(self.rendered), 1)

    def test_app_objects_are_never_joined_by_thumbnail_objects_between_steps(self):
        import bpy
        before = len(bpy.data.objects), len(bpy.data.scenes)
        counts = {k: len(getattr(bpy.data, k)) for k in ("meshes", "curves", "materials")}
        steps = library_geometry.thumbnail_steps(list(self.model.file.Objects),
                                                 self.path("t.png"))
        taken = 0
        for _ in steps:
            taken += 1
            self.assertEqual((len(bpy.data.objects), len(bpy.data.scenes)), before)
        self.assertGreater(taken, 4)
        half = library_geometry.thumbnail_steps(list(self.model.file.Objects),
                                                self.path("t.png"))
        for _ in range(3):
            next(half)
        half.close()
        self.assertEqual(counts, {k: len(getattr(bpy.data, k)) for k in counts})

    def test_an_unchanged_document_reuses_its_picture(self):
        for name, renders in (("a.3dm", 1), ("a.3dm", 1), ("b.3dm", 1)):
            self.model.save(self.path(name))
            self.pump()
            self.assertEqual(len(self.rendered), renders, name)
            self.assertIsNotNone(self.picture(self.path(name)))
        self.model.add_object(bridge.make_box((0, 20, 0), (9, 30, 0), 3.0), "Third", 0)
        self.model.save(self.path("b.3dm"))
        self.pump()
        self.assertEqual(len(self.rendered), 2)
        self.assertEqual(self.picture(self.path("b.3dm")), self.direct_picture())
        # as many objects as before, but not the same ones
        third = next(o for o in self.model.file.Objects if o.Attributes.Name == "Third")
        self.model.remove_object(str(third.Attributes.Id))
        self.model.add_object(bridge.make_box((0, 20, 0), (40, 60, 0), 3.0), "Third", 0)
        self.model.save(self.path("b.3dm"))
        self.pump()
        self.assertEqual(self.picture(self.path("b.3dm")), self.direct_picture())

    def test_the_picture_shows_the_saved_state_not_a_later_edit(self):
        expected = self.direct_picture()
        path = self.path("a.3dm")
        self.model.save(path)
        self.model.add_object(bridge.make_box((0, 50, 0), (40, 90, 0), 30.0), "Later", 0)
        self.assertNotEqual(self.direct_picture(), expected)
        self.pump()
        self.assertEqual(self.picture(path), expected)

    # -- what the late preview must never do --------------------------------------------
    def test_a_newer_file_at_the_path_is_never_replaced(self):
        path = self.path("a.3dm")
        for writer in ("same size and place", "replaced", "deleted"):
            with self.subTest(writer):
                self.model.save(path)
                self.written(path)
                if writer == "deleted":
                    os.remove(path)
                elif writer == "replaced":
                    Path(path + ".new").write_bytes(b"someone else's file")
                    os.replace(path + ".new", path)
                else:
                    data = Path(path).read_bytes()
                    Path(path).write_bytes(data[::-1])
                    os.utime(path, ns=(1, 1))
                expected = Path(path).read_bytes() if os.path.exists(path) else None
                self.pump()
                self.assertEqual(Path(path).read_bytes() if os.path.exists(path) else None,
                                 expected)
                self.assertEqual(self.leftovers(), [])

    def test_saving_again_discards_the_older_preview(self):
        path = self.path("a.3dm")
        self.model.save(path)
        self.written(path)
        older = self.pending()
        self.model.add_object(bridge.make_box((0, 20, 0), (9, 30, 0), 3.0), "Third", 0)
        self.model.save(path)
        self.assertIsNot(self.pending(), older)
        self.assertEqual(self.leftovers(), [], "the older prepared file was kept")
        self.assertEqual(len(r3.File3dm.Read(path).Objects), 3)
        self.pump()
        self.assertEqual(len(r3.File3dm.Read(path).Objects), 3)
        self.assertEqual(self.picture(path), self.direct_picture())

    def test_saving_again_while_the_older_preview_is_being_written(self):
        path = self.path("a.3dm")
        prepare = native_document.prepare_preview
        wrote, release = threading.Event(), threading.Event()

        def slow(*args, **kwargs):
            output = prepare(*args, **kwargs)
            wrote.set()
            release.wait(30)
            return output
        with patch.object(native_document, "prepare_preview", slow):
            self.model.save(path)
            self.pump(lambda: self.pending().thread is not None)
            self.assertTrue(wrote.wait(30))
            self.model.add_object(bridge.make_box((0, 20, 0), (9, 30, 0), 3.0), "Third", 0)
            self.model.save(path)
            release.set()
            self.pump()
        end = time.monotonic() + 10
        while self.leftovers() and time.monotonic() < end:
            time.sleep(0.01)
        self.assertEqual(self.leftovers(), [])
        self.assertEqual(len(r3.File3dm.Read(path).Objects), 3)
        self.assertEqual(self.picture(path), self.direct_picture())

    def test_it_waits_for_a_save_or_load_in_progress(self):
        path = self.path("a.3dm")
        for owner, name in ((save_queue, "busy"), (file_commands, "loading")):
            self.model.save(path)
            self.written(path)
            saved = file_preview.stamp(path)
            with patch.object(owner, name, lambda: True):
                for _ in range(10):
                    self.tick()
                self.assertEqual(file_preview.stamp(path), saved, name)
            self.pump()
            self.assertNotEqual(file_preview.stamp(path), saved, name)

    def test_closing_the_document_discards_the_preview(self):
        path = self.path("a.3dm")
        self.model.save(path)
        self.written(path)
        saved = Path(path).read_bytes()
        app_state.set_model(NarwhalModel())
        self.pump()
        self.assertEqual(Path(path).read_bytes(), saved)
        self.assertEqual((file_preview._jobs, self.leftovers()), ({}, []))

    def test_a_failed_render_or_writer_leaves_the_saved_file_as_it_was(self):
        def refuse(*_args, **_kwargs):
            raise RuntimeError("simulated failure")
        path = self.path("a.3dm")
        for owner, name in ((bridge, "render_still"), (native_document, "prepare_preview"),
                            (file_preview.os, "replace")):
            self.model._preview_picture = None
            self.model.save(path)
            saved = Path(path).read_bytes()
            with patch.object(owner, name, refuse):
                self.pump()
            self.assertEqual(Path(path).read_bytes(), saved, name)
            self.assertEqual((file_preview._jobs, self.leftovers()), ({}, []), name)

    def test_a_saved_link_stays_a_link(self):
        real, link = self.path("real.3dm"), self.path("link.3dm")
        self.model.save(real)
        self.pump()
        os.symlink(real, link)
        self.model.save(link)
        self.pump()
        self.assertTrue(os.path.islink(link))
        self.assertIsNotNone(self.picture(real))

    # -- Exit ------------------------------------------------------------------------
    def exit(self):
        source = (ROOT / "narwhal3d" / "ui.py").read_text()
        node = next(n for n in ast.parse(source).body
                    if isinstance(n, ast.FunctionDef) and n.name == "_exit_handler")
        scope = dict(__name__="narwhal3d._exit_fixture", __package__="narwhal3d",
                     _ai_shutdown=lambda: None, _remember_preferences=lambda _s: None,
                     user_preference_snapshot=lambda: {}, _EXIT_SAVE_WAIT=60.0)
        exec(compile(ast.unparse(node), "ui.py:_exit_handler", "exec"), scope)
        scope["_exit_handler"]()

    def test_save_then_exit_still_leaves_the_preview(self):
        archive, project = self.path("a.3dm"), self.path("a.narwhal")
        self.model.save(archive)
        file_commands.write_document(project, background=True)
        self.assertTrue(save_queue.busy())
        self.exit()
        for path in (archive, project):
            self.assertEqual(self.picture(path), self.direct_picture(), path)
        self.assertEqual(narwhal_document.load_model(project).object_count(), 2)
        self.assertEqual(self.leftovers(), [])

    def test_exit_gives_up_on_a_slow_preview_and_keeps_the_save(self):
        path = self.path("a.3dm")
        self.model.save(path)
        saved = Path(path).read_bytes()
        with patch.object(file_preview, "EXIT_S", 0.0):
            self.exit()
        self.assertEqual(self.rendered, [], "no work is started after the limit")
        self.assertEqual(Path(path).read_bytes(), saved)
        self.assertEqual((file_preview._jobs, self.leftovers()), ({}, []))

    def test_exit_never_replaces_a_file_changed_while_its_preview_was_written(self):
        path, prepare = self.path("a.3dm"), native_document.prepare_preview

        def overtaken(*args, **kwargs):
            output = prepare(*args, **kwargs)
            Path(path).write_bytes(b"someone else's file")
            return output
        self.model.save(path)
        with patch.object(native_document, "prepare_preview", overtaken):
            self.exit()
        self.assertEqual(Path(path).read_bytes(), b"someone else's file")
        self.assertEqual(self.leftovers(), [])


if __name__ == "__main__":
    result = unittest.TextTestRunner(verbosity=2).run(
        unittest.defaultTestLoader.loadTestsFromTestCase(DeferredPreviewTests))
    sys.exit(0 if result.wasSuccessful() else 1)
