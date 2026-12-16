"""Save-time file previews: render the document like a Library tile, let Rust store it.

The preview is the Library thumbnail render (`library_geometry._thumbnail`): an isolated
scene, an orthographic camera fitted to the visible objects' projected display bounds,
256x256. A raw viewport screenshot is used only when that render declines, and the reason
is logged. Python only because both are Blender render/operator calls that exist solely
inside the host process. Decoding, scaling, encoding and writing the
openNURBS preview record are Rust (`narwhal-document-core embed-preview`).

A preview never blocks or fails a save: any failure omits it and is logged.

In the app it also never delays one. MEASURED: the render was 75-85 % of every Save
(1.4-1.9 s of 1.8-2.4 s on 133 / 238 objects). `after_save` therefore only records what
the saved file shows; the render runs in short steps while nobody interacts, Rust writes
the complete file with its preview beside the saved one, and `_Job.commit` swaps it in if
that file is still exactly the one saved. The saved file is complete before any of this
starts, so a crash, a refusal or a newer save costs at most the picture.
"""
from __future__ import annotations

import os
import sys
import tempfile
import threading
import time


def _displayed(model):
    """True when `model` is the document shown in the running app (not a background save)."""
    try:
        import bpy
    except ImportError:
        return False
    from . import ui
    app = getattr(ui, "app_state", None)
    return not bpy.app.background and app is not None and getattr(app, "model", None) is model


def _capture(model, folder):
    """PNG of the active viewport when `model` is the displayed document, else None."""
    if not _displayed(model):
        return None
    import bpy
    from . import ui
    area = ui.active_pane_area()
    window = next((w for w in bpy.context.window_manager.windows
                   if area is not None and area in w.screen.areas[:]), None)
    if window is None or area.type != "VIEW_3D":
        return None
    path = os.path.join(folder, "capture.png")
    settings = bpy.context.scene.render.image_settings
    original = settings.file_format, settings.color_mode, settings.color_depth
    try:
        settings.file_format, settings.color_mode, settings.color_depth = "PNG", "RGB", "8"
        with bpy.context.temp_override(window=window, screen=window.screen, area=area):
            if bpy.ops.screen.screenshot_area(filepath=path) != {"FINISHED"}:
                return None
    finally:
        settings.file_format, settings.color_mode, settings.color_depth = original
    return path if os.path.isfile(path) else None


# OURS: the welcome window's Recent tile is about 136x78 points; render at that aspect
# so the tile's cover crop trims almost nothing.
TILE_SIZE = (256, 144)


def _visible(model, item):
    try:
        if not item.Attributes.Visible:
            return False
        return bool(model.file.Layers[int(item.Attributes.LayerIndex)].Visible)
    except Exception:  # noqa: BLE001 -- unknown visibility still belongs in the picture
        return True


def _shown(model):
    import rhino3dm as r3
    return [item for item in model.file.Objects if _visible(model, item)
            and not isinstance(item.Geometry, (r3.Point, r3.PointCloud))]


def _render(model, folder):
    """PNG of the visible objects framed like a Library thumbnail, or None if empty."""
    from . import library_geometry
    items = _shown(model)
    if not items:
        return None
    path = os.path.join(folder, "render.png")
    library_geometry._thumbnail(model, path, items, TILE_SIZE)
    return path if os.path.isfile(path) else None


def _framed(model, folder):
    """The Library-framed render; a viewport capture only if it declines (logged)."""
    try:
        return _render(model, folder)
    except Exception as exc:  # noqa: BLE001 -- named fallback, never silent
        print(f"[narwhal3d] framed preview declined ({exc}); using the viewport capture",
              file=sys.stderr)
        return _capture(model, folder)


def attach(document, model) -> bool:
    """Store a Library-framed preview in the just-written 3dm `document`. Never raises."""
    try:
        with tempfile.TemporaryDirectory(prefix="narwhal-preview-") as folder:
            capture = _framed(model, folder) if _displayed(model) else _capture(model, folder)
            if capture is None:
                return False
            from . import native_document
            if os.path.basename(capture) == "render.png":
                # transparent render: Rust lays it on the Library tile grid
                native_document.embed_tile_preview(document, capture)
            else:
                native_document.embed_preview(document, capture)
            return True
    except Exception as exc:  # noqa: BLE001 -- a preview must never cost the user a save
        print(f"[narwhal3d] preview image omitted from {os.path.basename(os.fspath(document))}: "
              f"{exc}", file=sys.stderr)
        return False


# ---------------------------------------------------------------------------
# After-save previews (the app)
# ---------------------------------------------------------------------------

#: OURS: main-thread time one idle step may take before the next one waits its turn.
#: (One object's display mesh, and the final render of ~0.1-0.2 s, are not divisible.)
SLICE_S = 0.008
GAP_S = 0.01
WAIT_S = 0.25
#: OURS: Exit finishes pending previews, but stops starting work after this long.
EXIT_S = 5.0

_scheduler = None
_idle = None
_jobs = {}               # real path of the saved file -> _Job; insertion order is work order
_polling = False


def install(scheduler, idle):
    """Let the app defer previews: `scheduler(fn)` calls `fn` on the main thread until it
    returns None; `idle()` is True while nobody is interacting."""
    global _scheduler, _idle, _polling
    _scheduler, _idle, _polling = scheduler, idle, False


def uninstall():
    global _scheduler, _idle
    for job in list(_jobs.values()):
        job.close()
    _jobs.clear()
    _scheduler = _idle = None


def defers(model):
    """True when the app previews this document's saves after they finish."""
    return _scheduler is not None and _displayed(model)


class Content:
    """What a save's preview shows: the document's immutable Undo payloads at the save, so
    later edits never appear in the picture of a file that does not have them."""

    def __init__(self, model):
        from types import SimpleNamespace
        from . import save_queue
        self.model = model
        self.state = save_queue._snapshot(save_queue._app())
        saved = model.snapshot().by_id
        self.items = [SimpleNamespace(
            Geometry=saved[str(item.Attributes.Id)]["geometry"],
            Attributes=SimpleNamespace(Name=item.Attributes.Name)) for item in _shown(model)]

    def same_picture(self, items):
        """Unchanged objects share one payload across snapshots, so identity is equality."""
        return len(items) == len(self.items) and all(
            a.Geometry is b.Geometry for a, b in zip(items, self.items))


def content(model):
    """`Content` for a save whose preview can wait, else None (no app, or it declined)."""
    if not defers(model):
        return None
    try:
        return Content(model)
    except Exception as exc:  # noqa: BLE001 -- a preview must never cost the user a save
        print(f"[narwhal3d] after-save preview declined: {exc}", file=sys.stderr)
        return None


def stamp(path):
    value = os.stat(path)
    return value.st_dev, value.st_ino, value.st_size, value.st_mtime_ns


def after_save(document, model):
    """The finished file `document` was just saved from `model`: preview it, later if the
    app allows that, else now. Never raises."""
    shown = content(model)
    if shown is None:
        return attach(document, model)
    try:
        schedule(document, shown, stamp(document))
        return True
    except Exception as exc:  # noqa: BLE001
        print(f"[narwhal3d] after-save preview declined: {exc}", file=sys.stderr)
        return False


def schedule(document, shown, saved):
    """Preview `document` (identified by `saved`, its `stamp`) when the app is idle. The
    newest save of a file replaces whatever an older one was still preparing."""
    global _polling
    path = os.path.realpath(document)      # a saved link keeps pointing at its file
    older = _jobs.pop(path, None)
    if older is not None:
        older.close()
    _jobs[path] = _Job(path, shown, saved)
    if not _polling:
        _polling = True
        try:
            _scheduler(_poll)
        except Exception:
            _polling = False
            raise


#: OURS: a display mesh slower than this to build is kept for the document's next preview.
#: MEASURED (0160): 5 of 133 objects -- imported polysurfaces -- took 0.92 of 1.00 s.
KEEP_S = 0.02


def _remembered(model, items):
    """`geometry_display_spec`, remembering the slow ones while their payload is shown."""
    from . import bridge
    wanted = {id(item.Geometry) for item in items}
    held = model._preview_meshes = {
        key: value for key, value in getattr(model, "_preview_meshes", {}).items()
        if key in wanted}

    def display(geometry):
        known = held.get(id(geometry))     # holds the payload too, so its id stays its own
        if known is not None:
            return known[1]
        started = time.monotonic()
        spec = bridge.geometry_display_spec(geometry)
        if time.monotonic() - started >= KEEP_S:
            held[id(geometry)] = geometry, spec
        return spec
    return display


class _Job:
    def __init__(self, path, shown, saved):
        self.path, self.shown, self.saved = path, shown, saved
        self.folder = tempfile.TemporaryDirectory(prefix="narwhal-preview-")
        self.image = self.steps = self.thread = self.error = None
        self.output = None

    def current(self):
        """False once the document was closed or the file is no longer the one saved."""
        try:
            return _displayed(self.shown.model) and stamp(self.path) == self.saved
        except OSError:
            return False

    def draw(self, budget):
        """Advance the picture by about `budget` seconds (None: all of it)."""
        from . import library_geometry
        model, items = self.shown.model, self.shown.items
        if self.steps is None:
            self.image = os.path.join(self.folder.name, "render.png")
            held = getattr(model, "_preview_picture", None)
            if held is not None and self.shown.same_picture(held[0]):
                with open(self.image, "wb") as stream:
                    stream.write(held[1])
                return True
            self.steps = library_geometry.thumbnail_steps(
                items, self.image, TILE_SIZE, _remembered(model, items))
        started = time.monotonic()
        try:
            for _step in self.steps:
                if budget is not None and time.monotonic() - started >= budget:
                    return False
            with open(self.image, "rb") as stream:
                model._preview_picture = items, stream.read()
        except Exception as exc:  # noqa: BLE001 -- named fallback, never silent
            from . import save_queue
            if save_queue._snapshot(save_queue._app()) != self.shown.state:
                raise RuntimeError(f"{exc}; the document was edited since") from exc
            print(f"[narwhal3d] framed preview declined ({exc}); using the viewport capture",
                  file=sys.stderr)
            self.image = _capture(model, self.folder.name)
            if self.image is None:
                raise
        return True

    def write(self):
        self.thread = threading.Thread(target=self._prepare, name="narwhal-preview")
        self.thread.start()

    def _prepare(self):
        """Off the main thread: Rust writes the whole file plus preview to a sibling of `path`."""
        from . import native_document
        try:
            self.output = native_document.prepare_preview(
                self.path, self.image, tile=os.path.basename(self.image) == "render.png")
        except Exception as exc:  # noqa: BLE001 -- reported on the main thread
            self.error = exc

    def commit(self):
        """Main thread, where every save starts and finishes: swap the prepared file in."""
        if self.error is not None:
            raise self.error
        if not self.current():
            return False
        os.replace(self.output, self.path)
        self.output = None
        return True

    def close(self):
        """Drop everything this job made; the saved file is untouched."""
        if self.steps is not None:
            self.steps.close()
        if self.thread is not None and self.thread.is_alive():
            # The writer cannot be interrupted: let it end, then sweep up after it.
            threading.Thread(target=self._sweep, name="narwhal-preview-sweep").start()
        else:
            self._sweep()

    def _sweep(self):
        if self.thread is not None:
            self.thread.join()
        if self.output is not None:
            try:
                os.remove(self.output)
            except OSError:
                pass
        self.folder.cleanup()


def _held():
    """A save or load in progress may be reading or replacing the very file."""
    from . import file_commands, save_queue
    return save_queue.busy() or file_commands.loading()


def _drop(job, exc=None):
    if exc is not None:
        print(f"[narwhal3d] preview image omitted from {os.path.basename(job.path)}: {exc}",
              file=sys.stderr)
    if _jobs.get(job.path) is job:
        del _jobs[job.path]
    job.close()


def _poll():
    """Main thread, from the scheduler: one short step of the oldest pending preview."""
    global _polling
    job = next(iter(_jobs.values()), None)
    if job is None:
        _polling = False
        return None
    try:
        if _held():
            return WAIT_S
        if not job.current():
            _drop(job)
        elif job.thread is None:
            if not _idle():
                return WAIT_S
            if job.draw(SLICE_S):
                job.write()
        elif not job.thread.is_alive():
            job.commit()
            _drop(job)
    except Exception as exc:  # noqa: BLE001 -- a preview must never cost the user anything
        _drop(job, exc)
    return GAP_S


def finish():
    """Exit, after every save has finished: complete the pending previews now."""
    deadline = time.monotonic() + EXIT_S
    for job in list(_jobs.values()):
        try:
            if time.monotonic() < deadline and not _held() and job.current():
                if job.thread is None:
                    job.draw(None)
                    job.write()
                job.thread.join(max(0.0, deadline - time.monotonic()))
                if not job.thread.is_alive():
                    job.commit()
            _drop(job)
        except Exception as exc:  # noqa: BLE001
            _drop(job, exc)
