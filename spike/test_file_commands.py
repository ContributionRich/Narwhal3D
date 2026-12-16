"""Headless-Blender tests for Save, SaveAs, New, Open, and Exit workflows.

A scripted file-dialog backend records each interaction so tests can assert both the
resulting native documents and whether a dialog or command-line prompt was requested.
"""
import math
import os
import runpy
import shutil
import sys
import tempfile
import traceback

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

import rhino3dm as r3  # noqa: E402

from narwhal3d import filedialog, narwhal_document  # noqa: E402
from narwhal3d.state import app_state  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402

results = []


def check(ok, label, detail=""):
    results.append((bool(ok), label, detail))


class Fake:
    """A scripted user. Each list is consumed in order; a call with nothing scripted
    is a test failure (the command asked something the test did not expect)."""

    def __init__(self, save=(), open_=(), ask=()):
        self.save_answers = list(save)
        self.open_answers = list(open_)
        self.ask_answers = list(ask)
        self.calls = []

    def _next(self, kind, queue):
        self.calls.append(kind)
        if not queue:
            raise AssertionError(f"unexpected {kind} dialog")
        return queue.pop(0)

    def save(self, title, start, filters):
        self.calls.append(("save-start", start))
        self.calls.append(("save-filters", filters))
        return self._next("save", self.save_answers)

    def open(self, title, start, filters):
        return self._next("open", self.open_answers)

    def ask(self, title, text):
        self.calls.append(("ask-title", title))
        self.calls.append(("ask-text", text))
        return self._next("ask", self.ask_answers)


def kinds(fake):
    return [c for c in fake.calls if isinstance(c, str)]


def fresh():
    app_state.set_model(NarwhalModel())
    app_state.doc_path = None
    app_state.mark_saved()
    app_state.active_command = None


def draw_line(a="w0,0,0", b="w10,0,0"):
    app_state.feed_line("Line")
    app_state.feed_line(a)
    app_state.feed_line(b)


def last():
    return app_state.history[-1] if app_state.history else ""


def objects_in(path):
    if path.lower().endswith(narwhal_document.EXTENSION):
        try:
            return len(narwhal_document.load_model(path).file.Objects)
        except Exception:
            return None
    f = r3.File3dm.Read(path)
    return None if f is None else len(f.Objects)


TMP = tempfile.mkdtemp(prefix="narwhal3d_f_d_")
# Sections that switch the data folder put this one back; removing the variable instead would
# send later saves to the recent-files list and receipts of the person running the suite.
SUITE_DATA = os.environ.setdefault("NARWHAL3D_DATA_DIR", os.path.join(TMP, "suite-data"))
OK, CANCEL, UNAV = filedialog.OK, filedialog.CANCEL, filedialog.UNAVAILABLE


def run():
    # -- 0. Save on an untitled model prompts instead of writing implicitly ------
    fresh()
    draw_line()
    fake = Fake(save=[(CANCEL, None)])
    filedialog.set_backend(fake)
    app_state.feed_line("Save")

    check(kinds(fake) == ["save"] and "cancelled" in last(),
          "an Untitled model's Save ASKS for a name; cancelling saves nothing",
          f"{kinds(fake)} {last()!r}")
    check(app_state.doc_path is None and app_state.doc_modified(),
          "and the model stays Untitled and modified", f"{app_state.doc_path}")

    # -- 1. first Save: dialog -> file written, model is now that file ----------
    p1 = os.path.join(TMP, "part")              # no extension typed
    fake = Fake(save=[(OK, p1)])
    filedialog.set_backend(fake)
    app_state.feed_line("Save")
    want = p1 + ".narwhal"
    check(os.path.exists(want) and objects_in(want) == 1,
          "Save writes the model, adding Narwhal's native extension", f"{last()!r}")
    check(app_state.doc_path == want and app_state.model.path == want
          and not app_state.doc_modified(),
          "the model and resource base now use the native file path", f"{app_state.doc_path}")
    check(not [f for f in os.listdir(TMP) if f.endswith(".tmp")],
          "no temporary file is left behind", f"{os.listdir(TMP)}")

    # -- 2. change -> modified; Save again writes back WITHOUT asking -----------
    draw_line("w0,5,0", "w10,5,0")
    check(app_state.doc_modified(), "drawing something marks the model modified")
    fake = Fake()                                # any dialog would fail the test
    filedialog.set_backend(fake)
    app_state.feed_line("Save")
    check(kinds(fake) == [] and objects_in(want) == 2 and not app_state.doc_modified(),
          "Save on a model that has a file writes straight back -- no dialog",
          f"{kinds(fake)} objects={objects_in(want)} {last()!r}")

    # -- 3. undo after saving -> modified; redo back -> unmodified ---------------
    app_state.feed_line("Undo")
    check(app_state.doc_modified(), "Undo after a save makes the model differ from "
          "its file (modified)")
    app_state.feed_line("Redo")
    check(not app_state.doc_modified(), "Redo back to the saved state reads "
          "unmodified again")

    # -- 4. SaveAs: always asks; the model BECOMES the new file -----------------
    p2 = os.path.join(TMP, "copy.narwhal")
    fake = Fake(save=[(OK, p2)])
    filedialog.set_backend(fake)
    app_state.feed_line("SaveAs")
    starts = [c[1] for c in fake.calls if isinstance(c, tuple) and c[0] == "save-start"]
    filters = [c[1] for c in fake.calls if isinstance(c, tuple) and c[0] == "save-filters"]
    check(kinds(fake) == ["save"] and objects_in(p2) == 2 and app_state.doc_path == p2,
          "SaveAs always asks, writes, and the model becomes the new file",
          f"{kinds(fake)} {app_state.doc_path}")
    check(starts and starts[0] == want,
          "the Save As dialog opens on the current file", f"{starts}")
    expected_filters = (
        ("Narwhal 3D Projects", "*.narwhal"),
        ("3DM Models", "*.3dm"),
    )
    check(filters == [expected_filters] and filters[0][0][1] == "*.narwhal",
          "Save As defaults to Narwhal and offers only document-preserving formats",
          repr(filters))

    interchange = os.path.join(TMP, "copy.3dm")
    fake = Fake(save=[(OK, interchange)])
    filedialog.set_backend(fake)
    app_state.feed_line("SaveAs")
    check(objects_in(interchange) == 2 and app_state.doc_path == p2
          and "unchanged" in last(),
          "Save As .3dm is an interchange export and does not replace the native project",
          f"path={app_state.doc_path} {last()!r}")

    # -- 5. a format nobody writes: refused BY NAME, nothing written -----------
    # Use a format that is still unsupported; STEP is handled by Export.
    p3 = os.path.join(TMP, "part.dwg")
    fake = Fake(save=[(OK, p3)])
    filedialog.set_backend(fake)
    app_state.feed_line("SaveAs")
    check(not os.path.exists(p3) and "not implemented" in last()
          and app_state.doc_path == p2,
          "saving as .dwg is refused by name and nothing changes", f"{last()!r}")

    # -- 5b. Lossy/specialized formats belong to Export or Print, not Save As --
    for extension in (".step", ".stp", ".stl", ".obj", ".dxf", ".cdr", ".ai", ".pdf", ".svg"):
        specialized = os.path.join(TMP, "specialized" + extension)
        fake = Fake(save=[(OK, specialized)])
        filedialog.set_backend(fake)
        app_state.feed_line("SaveAs")
        check(not os.path.exists(specialized) and app_state.doc_path == p2
              and "use .narwhal, or Export" in last(),
              f"Save As keeps {extension} in Export/Print instead of losing document content",
              f"{last()!r}")

    # -- 6. a folder that does not exist: refused, the document keeps its file ---
    fake = Fake(save=[(OK, os.path.join(TMP, "nope", "x.narwhal"))])
    filedialog.set_backend(fake)
    app_state.feed_line("SaveAs")
    check("does not exist" in last() and app_state.doc_path == p2,
          "an impossible path is reported; the model keeps its file", f"{last()!r}")

    # -- 7. no dialog tool: Save PROMPTS on the command line --------------------
    fresh()
    draw_line()
    filedialog.set_backend(type("None_", (), {
        "save": lambda *a: (UNAV, None), "open": lambda *a: (UNAV, None),
        "ask": lambda *a: (UNAV, None)})())
    app_state.feed_line("Save")
    prompting = app_state.active_command is not None
    p4 = os.path.join(TMP, "typed.narwhal")
    app_state.feed_line(p4)
    check(prompting and objects_in(p4) == 1 and app_state.doc_path == p4,
          "with no dialog available Save asks for the name on the command line",
          f"prompting={prompting} {last()!r}")

    # -- 7b. no dialog + unsaved changes: New REFUSES rather than discard --------
    draw_line("w0,9,0", "w3,9,0")
    app_state.feed_line("New")
    check(len(app_state.model.file.Objects) == 2 and "unsaved" in last(),
          "New with unsaved changes and no way to ask does NOT discard the model",
          f"{last()!r}")

    # -- 8. New with unsaved changes: Cancel keeps everything -------------------
    fake = Fake(ask=[(CANCEL, None)])
    filedialog.set_backend(fake)
    app_state.feed_line("New")
    asked = [c[1] for c in fake.calls if isinstance(c, tuple) and c[0] == "ask-text"]
    titles = [c[1] for c in fake.calls if isinstance(c, tuple) and c[0] == "ask-title"]
    check(len(app_state.model.file.Objects) == 2 and "cancelled" in last()
          and asked and "typed.narwhal" in asked[0] and titles == ["Narwhal 3D"],
          "New asks under the Narwhal 3D title; Cancel keeps the model",
          f"titles={titles} asked={asked} {last()!r}")

    # -- 8b. in-app question (Linux): New waits, then runs again with the answer --
    shown = []
    filedialog.set_backend(type("InApp", (), {"in_app": True})())
    filedialog.set_prompter(lambda title, text, buttons, detail: shown.append(text) or True)
    try:
        app_state.feed_line("New")
        waited = len(app_state.model.file.Objects) == 2 and "answer" in last()
        filedialog.answer("Narwhal 3D", shown[0] if shown else "", CANCEL)
        kept = len(app_state.model.file.Objects) == 2 and "cancelled" in last()
        check(waited and kept and len(shown) == 1,
              "in-app question: New waits for the popup; Cancel then keeps the model",
              f"shown={shown} {last()!r}")
    finally:
        filedialog.set_prompter(None)

    # -- 9. New, answer No: empty Untitled model, nothing written ----------------
    before = objects_in(p4)
    fake = Fake(ask=[(OK, "no")])
    filedialog.set_backend(fake)
    app_state.feed_line("New")
    check(len(app_state.model.file.Objects) == 0 and app_state.doc_path is None
          and objects_in(p4) == before and not app_state.doc_modified(),
          "New, No: an empty Untitled model; the file on disk is untouched",
          f"objs={len(app_state.model.file.Objects)} {app_state.doc_path}")

    # -- 10. New, answer Yes on an Untitled model: asks for a name, saves, new ---
    draw_line()
    p5 = os.path.join(TMP, "before_new.narwhal")
    fake = Fake(ask=[(OK, "yes")], save=[(OK, p5)])
    filedialog.set_backend(fake)
    app_state.feed_line("New")
    check(kinds(fake) == ["ask", "save"] and objects_in(p5) == 1
          and len(app_state.model.file.Objects) == 0,
          "New, Yes: saves (asking for a name), THEN starts the new model",
          f"{kinds(fake)} {last()!r}")

    # -- 11. Open: loads the file; the model is that file, unmodified ------------
    fake = Fake(open_=[(OK, p2)])
    filedialog.set_backend(fake)
    import gc
    gc_calls = []
    real_gc = {n: getattr(gc, n) for n in ("unfreeze", "collect", "freeze")}
    for n_, f_ in real_gc.items():
        setattr(gc, n_, (lambda n__, f__: lambda *a, **k: (gc_calls.append(n__),
                                                          f__(*a, **k))[1])(n_, f_))
    try:
        app_state.feed_line("Open")
    finally:
        for n_, f_ in real_gc.items():
            setattr(gc, n_, f_)
    check(len(app_state.model.file.Objects) == 2 and app_state.doc_path == p2
          and not app_state.doc_modified(),
          "Open loads the file; it is the current file and unmodified",
          f"{last()!r}")
    # Large imported models can leave hundreds of thousands of long-lived Python objects,
    # making later full garbage collections land in drag and undo frames. Open freezes them after
    # collecting what the previous document left (unfreeze first, or it stays stranded).
    check(gc_calls[-3:] == ["unfreeze", "collect", "freeze"] and gc.get_freeze_count() > 0,
          "Open settles the heap: the last document's objects unfrozen and collected, "
          "the new one's frozen out of later collections", f"{gc_calls}")

    # -- 12. Open with unsaved changes asks first; Cancel leaves everything -----
    draw_line("w0,20,0", "w5,20,0")
    fake = Fake(ask=[(CANCEL, None)])
    filedialog.set_backend(fake)
    app_state.feed_line("Open")
    check(kinds(fake) == ["ask"] and len(app_state.model.file.Objects) == 3,
          "Open with unsaved changes asks first; Cancel opens nothing",
          f"{kinds(fake)}")

    # -- 12b. headless (`blender -b`): NO real dialog may open ------------------
    # MEASURED: the e2e suite's Open/Save reached the real kdialog from a background
    # run; it exited at once as a cancel, so Open silently did nothing. With no
    # backend forced, a background process must report no dialog -> the command
    # line prompt, which is what scripted input expects.
    filedialog.set_backend(None)
    check(filedialog.headless() and filedialog.backend() is None,
          "under blender -b there is no dialog backend (never a real dialog)",
          f"headless={filedialog.headless()} backend={filedialog.backend()}")
    fresh()
    draw_line()
    app_state.feed_line("Save")
    p6 = os.path.join(TMP, "headless.narwhal")
    app_state.feed_line(p6)
    check(objects_in(p6) == 1, "and Save then takes the typed name", f"{last()!r}")

    # -- 14. Exit is tied to the file ----------------------------------------
    from narwhal3d import file_commands

    # Public data and recovery paths use only the Narwhal 3D namespace.
    saved_paths = {name: os.environ.get(name) for name in (
        "HOME", "NARWHAL3D_DATA_DIR")}
    try:
        home = os.path.join(TMP, "identity-home")
        os.environ["HOME"] = home
        os.environ.pop("NARWHAL3D_DATA_DIR", None)
        new_data = os.path.join(home, ".local", "share", "narwhal3d")
        recovery = os.path.join(new_data, "autosave")
        check(file_commands._data_dir() == new_data
              and file_commands.recovery_dir() == recovery,
              "default data and recovery paths use ~/.local/share/narwhal3d",
              f"data={file_commands._data_dir()} recovery={file_commands.recovery_dir()}")
        check(file_commands._recovery_dirs() == [recovery],
              "recovery scans only the canonical Narwhal 3D directory",
              f"directories={file_commands._recovery_dirs()}")

        override = os.path.join(TMP, "narwhal3d-data")
        os.environ["NARWHAL3D_DATA_DIR"] = override
        check(file_commands._data_dir() == override
              and file_commands._recovery_dirs() == [os.path.join(override, "autosave")],
              "$NARWHAL3D_DATA_DIR is the only data-directory override")
    finally:
        for name, value in saved_paths.items():
            os.environ.pop(name, None)
            if value is not None:
                os.environ[name] = value

    quits = []
    file_commands.quitter = lambda: quits.append(1)
    os.environ["NARWHAL3D_DATA_DIR"] = os.path.join(TMP, "data")
    try:
        fresh()
        draw_line()
        fake = Fake(ask=[(CANCEL, None)])
        filedialog.set_backend(fake)
        app_state.feed_line("Exit")
        check(kinds(fake) == ["ask"] and not quits and app_state.doc_modified(),
              "Exit with unsaved changes ASKS; Cancel keeps the program open",
              f"{kinds(fake)} quits={quits}")
        p7 = os.path.join(TMP, "exit_yes.narwhal")
        fake = Fake(ask=[(OK, "yes")], save=[(OK, p7)])
        filedialog.set_backend(fake)
        app_state.feed_line("Exit")
        check(objects_in(p7) == 1 and quits == [1],
              "Exit, Yes: saves (asking for a name when Untitled), THEN quits",
              f"{kinds(fake)} quits={quits}")
        draw_line("w0,3,0", "w4,3,0")
        filedialog.set_backend(Fake(ask=[(OK, "no")]))
        app_state.feed_line("Exit")
        check(quits == [1, 1] and app_state.doc_modified()
              and file_commands.intentional_exit_ready() and objects_in(p7) == 1,
              "Exit, No: commits explicit discard without pretending the document "
              "was saved or overwriting the earlier Save", f"quits={quits}")
        fresh()
        filedialog.set_backend(Fake())                 # nothing may be asked
        app_state.feed_line("Exit")
        check(quits == [1, 1, 1], "Exit with nothing unsaved quits without asking")

        # the window's close button: no question is possible -> a recovery copy
        draw_line()
        rp = file_commands.write_recovery()
        check(rp is not None and objects_in(rp) == 1
              and rp.startswith(file_commands.recovery_dir()),
              "an exit with unsaved changes writes a RECOVERY copy (window close "
              "button: nothing can be asked)", f"{rp}")
        note = file_commands.recovery_notice() or ""
        check(rp and os.path.basename(rp) in note,
              "and the next start announces it on the command line", f"{note!r}")
        app_state.mark_saved()
        check(file_commands.write_recovery() is None,
              "a model with no unsaved changes writes no recovery copy")
        fresh()
        app_state.ctx.note_change("Layer settings")
        app_state.model.add_layer("Unsaved Settings", (1, 2, 3))
        empty_recovery = file_commands.write_recovery()
        check(empty_recovery is not None and objects_in(empty_recovery) == 0,
              "recovery preserves metadata-only changes in a zero-object document",
              repr(empty_recovery))
    finally:
        file_commands.quitter = None
        os.environ["NARWHAL3D_DATA_DIR"] = SUITE_DATA

    # Exercise the real Blender timer callback and Exit/Save commands without
    # quitting the test host. Only the final host quit and dialogs are scripted.
    from pathlib import Path
    restart = runpy.run_path(os.path.join(ROOT, "launch", "bootstrap.py"))["_update_exit_request"]
    request = Path(TMP) / "welcome.request"
    signal = request.with_suffix(".restart")
    approved = request.with_suffix(".restart-approved")
    declined = request.with_suffix(".restart-declined")
    quits = []
    file_commands.quitter = lambda: quits.append(approved.is_file())
    saved_request = os.environ.get("NARWHAL3D_WELCOME_REQUEST")
    from narwhal3d import save_queue
    Pump = runpy.run_path(os.path.join(ROOT, "spike", "test_save_queue.py"))["Pump"]
    pump = Pump()
    saved_exit_scheduler = file_commands._exit_scheduler
    saved_queue_scheduler = save_queue._scheduler
    save_queue.install(pump.schedule)
    file_commands._exit_scheduler = pump.schedule
    os.environ["NARWHAL3D_WELCOME_REQUEST"] = str(request)
    try:
        fresh()
        draw_line()
        model = app_state.model
        for label, fake in (
            ("Cancel at exit", Fake(ask=[(CANCEL, None)])),
            ("Cancel Save As", Fake(ask=[(OK, "yes")], save=[(CANCEL, None)])),
            ("Save fails", Fake(ask=[(OK, "yes")], save=[(OK, str(request / "failed.narwhal"))])),
        ):
            filedialog.set_backend(fake)
            signal.touch()
            restart()
            pump.run(lambda: not file_commands._exit_polling)
            check(not signal.exists() and declined.is_file() and not approved.exists()
                  and not quits and app_state.doc_modified() and app_state.model is model,
                  f"Update restart: {label} preserves the running document and denies apply")
            declined.unlink(missing_ok=True)
        # -- an active command: refused WITHOUT any dialog; the document stays open --
        # A distinct short-circuit in the bridge: with a command in progress it declines
        # before ExitCmd is even started, so no dialog may open and the running command
        # and its document must both survive untouched. Reuses the current model (still
        # holding its line) so the successful-Save case below still sees that one object.
        model = app_state.model
        app_state.feed_line("Line")            # a two-point command: active, awaiting its first point
        check(app_state.active_command is not None,
              "an active command is present before the update-restart refusal is tested")
        filedialog.set_backend(Fake())          # nothing may be asked at all
        signal.touch()
        restart()
        check(not signal.exists() and declined.is_file() and not approved.exists()
              and not quits and app_state.active_command is not None
              and app_state.model is model,
              "Update restart: an active command is refused without any dialog; the "
              "command and document stay open and no approval is published")
        declined.unlink(missing_ok=True)
        app_state.cancel()
        path = str(Path(TMP) / "restart-saved.narwhal")
        check(file_commands._data_dir() == SUITE_DATA,
              "Update restart: this save records into the suite's own data folder",
              file_commands._data_dir())
        filedialog.set_backend(Fake(ask=[(OK, "yes")], save=[(OK, path)]))
        signal.touch()
        restart()
        check(not approved.exists() and not quits,
              "Update restart: pending Save never approves before validated completion")
        pump.run(lambda: not file_commands._exit_polling)
        check(not signal.exists() and approved.is_file() and not declined.exists()
              and quits == [True] and not app_state.doc_modified() and objects_in(path) == 1,
              "Update restart: successful Save publishes approval before quitting")
    finally:
        file_commands.cancel_exit()
        save_queue.drain()
        file_commands._exit_scheduler = saved_exit_scheduler
        if saved_queue_scheduler is None:
            save_queue.uninstall()
        else:
            save_queue.install(saved_queue_scheduler)
        file_commands.quitter = None
        if saved_request is None:
            os.environ.pop("NARWHAL3D_WELCOME_REQUEST", None)
        else:
            os.environ["NARWHAL3D_WELCOME_REQUEST"] = saved_request

    # -- 15. Open of an interchange file -------------------------------------
    os.environ["NARWHAL3D_DATA_DIR"] = os.path.join(TMP, "data2")
    try:
        from narwhal3d import dxf_writer
        dxf = os.path.join(TMP, "plate.dxf")
        dxf_writer.write_dxf(dxf, [{"type": "CIRCLE", "center": (0, 0, 0),
                                    "radius": 5.0, "layer": "0", "color": 7}])
        fresh()
        filedialog.set_backend(Fake(open_=[(OK, dxf)]))
        app_state.feed_line("Open")
        objs = app_state.model.file.Objects
        circ = objs[0].Geometry.TryGetCircle() if len(objs) else None
        check(len(objs) == 1 and circ is not None and abs(circ.Radius - 5.0) < 1e-9
              and app_state.doc_path is None and not app_state.doc_modified(),
              "Open of a .dxf opens it as a NEW Untitled model, exact circle",
              f"{len(objs)} {last()!r}")
        p8 = os.path.join(TMP, "plate.narwhal")
        fake = Fake(save=[(OK, p8)])
        filedialog.set_backend(fake)
        app_state.feed_line("Save")
        starts = [c[1] for c in fake.calls if isinstance(c, tuple) and c[0] == "save-start"]
        check(starts == [p8] and objects_in(p8) == 1,
              "its first Save suggests the interchange name with Narwhal's native extension",
              f"{starts}")
        from narwhal3d import file_commands as _fc
        rec = _fc.recent_items()
        check(rec[:2] == [p8, dxf], "File > Recent lists them newest first", f"{rec}")
        filedialog.set_backend(Fake(open_=[(OK, os.path.join(TMP, "x.dwg"))]))
        app_state.feed_line("Open")
        check("not implemented" in last(), "an unread format is refused by name",
              f"{last()!r}")
    finally:
        os.environ["NARWHAL3D_DATA_DIR"] = SUITE_DATA

    # -- 16. the native container's exact-master suite is part of this registered gate
    native_suite_error = None
    try:
        runpy.run_path(os.path.join(ROOT, "spike", "test_narwhal_document.py"),
                       run_name="narwhal_document_embedded_test")
    except Exception as exc:  # noqa: BLE001
        native_suite_error = traceback.format_exc()
    check(native_suite_error is None,
          "the registered file workflow includes exact native-container round trips",
          native_suite_error or "")

    # -- 16b. IncrementalSave: numbered copy without changing the current model -
    inc_dir = os.path.join(TMP, "incremental_save")
    os.makedirs(inc_dir, exist_ok=True)
    os.environ["NARWHAL3D_DATA_DIR"] = os.path.join(TMP, "data_inc")
    try:
        from narwhal3d import (
            file_commands as _fc,
            kernel as _kernel,
            narwhal_document as _ndoc,
            native_pure as _np,
        )
        from narwhal3d.kernel import occt_backend as _occt

        # Untitled model: refused by name, nothing written, no dialog.
        fresh()
        draw_line()
        fake = Fake()
        filedialog.set_backend(fake)
        app_state.feed_line("IncrementalSave")
        check(kinds(fake) == [] and "save the model first" in last().lower()
              and os.listdir(inc_dir) == [],
              "IncrementalSave on an Untitled model refuses by name and writes nothing",
              f"calls={kinds(fake)} msg={last()!r}")

        # Save to A 001.narwhal, then modify it with an exact-master cylinder.
        a001 = os.path.join(inc_dir, "A 001.narwhal")
        filedialog.set_backend(Fake(save=[(OK, a001)]))
        app_state.feed_line("Save")
        app_state.feed_line("Cylinder")
        app_state.feed_line("w0,0,0")
        app_state.feed_line("5")
        app_state.feed_line("10")
        check(app_state.doc_path == a001 and app_state.doc_modified(),
              "IncrementalSave setup: modified model at A 001.narwhal")
        rec_before = list(_fc.recent_items())
        undo_serial_before = app_state.ctx.undo.top_serial

        # Run IncrementalSave -> writes A 002.narwhal; model path, modified flag,
        # recent list, and Undo stack are all untouched, and reopened A 002 keeps
        # its exact analytic cylinder master ({CYLINDER: 1, PLANE: 2}).
        filedialog.set_backend(Fake())
        app_state.feed_line("IncrementalSave")
        a002 = os.path.join(inc_dir, "A 002.narwhal")
        check(os.path.exists(a002) and objects_in(a002) == 2,
              "IncrementalSave writes A 002.narwhal with current object count",
              f"exists={os.path.exists(a002)} objs={objects_in(a002)} msg={last()!r}")
        reopened_a002 = _ndoc.load_model(a002)
        _ndoc.commit_masters(reopened_a002)
        # A Cylinder is a natively analytic rhino3dm brep (ANALYTIC + recipe), not an
        # OCCT master/proxy pair: measure the reopened document geometry itself, replayed
        # exactly from its recorded recipe, against the closed form pi r^2 h.
        from narwhal3d import bridge as _bridge
        exact_objs = [o for o in reopened_a002.file.Objects
                      if _kernel.representation_of(o.Geometry) == _kernel.ANALYTIC
                      and isinstance(o.Geometry, r3.Brep)]
        cyl_shape = _bridge._occt_operand(exact_objs[0].Geometry) if exact_objs else None
        cyl_faces = _occt.face_types(cyl_shape) if cyl_shape is not None else {}
        cyl_volume = _occt.volume(cyl_shape) if cyl_shape is not None else -1.0
        check(len(exact_objs) == 1
              and len(exact_objs[0].Geometry.Faces) == 3
              and cyl_faces == {"CYLINDER": 1, "PLANE": 2}
              and abs(cyl_volume - math.pi * 25.0 * 10.0) < 1e-9 * cyl_volume
              and _occt.is_airtight(cyl_shape),
              "reopened A 002.narwhal keeps the exact cylinder ({CYLINDER: 1, PLANE: 2}, vol pi*r^2*h)",
              f"count={len(exact_objs)} faces={cyl_faces!r} vol={cyl_volume!r}")
        check(app_state.doc_path == a001 and app_state.model.path == a001,
              "IncrementalSave leaves doc_path and model.path at A 001.narwhal",
              f"doc_path={app_state.doc_path!r} model.path={app_state.model.path!r}")
        check(app_state.doc_modified(),
              "IncrementalSave leaves the current model marked modified")
        check(_fc.recent_items() == rec_before,
              "IncrementalSave does not add the copy to Recent files",
              f"before={rec_before} after={_fc.recent_items()}")
        check(app_state.ctx.undo.top_serial == undo_serial_before,
              "IncrementalSave records no Undo step",
              f"before={undo_serial_before} after={app_state.ctx.undo.top_serial}")

        # Existing A 002.narwhal on disk -> writes A 003.narwhal and leaves A 002 untouched.
        with open(a002, "rb") as _h:
            a002_bytes_before = _h.read()
        draw_line("w0,25,0", "w10,25,0")
        app_state.feed_line("IncrementalSave")
        a003 = os.path.join(inc_dir, "A 003.narwhal")
        with open(a002, "rb") as _h:
            a002_bytes_after = _h.read()
        check(os.path.exists(a003) and objects_in(a003) == 3
              and a002_bytes_after == a002_bytes_before
              and app_state.doc_path == a001 and app_state.model.path == a001,
              "IncrementalSave skips existing A 002.narwhal, writes A 003.narwhal, "
              "and leaves A 002 untouched",
              f"objs3={objects_in(a003)} doc_path={app_state.doc_path!r}")

        # Surrogate-escaped sibling filenames are skipped cleanly; lone surrogate current_name refused.
        check(_np.next_incremental_save_name("A 001.narwhal", ("bad\udc80.narwhal", "A 002.narwhal")) == "A 003.narwhal",
              "IncrementalSave skips surrogate-escaped sibling filenames cleanly")
        bad_utf8_raised = False
        try:
            _np.next_incremental_save_name("bad\udc80.narwhal", ())
        except _np.NativeIncrementalSaveError:
            bad_utf8_raised = True
        check(bad_utf8_raised, "IncrementalSave refuses lone-surrogate current filename")

        # Extensionless current path normalises to .narwhal before collision check.
        m001 = os.path.join(inc_dir, "Mouse 001.narwhal")
        with open(m001, "wb") as _h:
            _h.write(b"KEEP_M001")
        app_state.doc_path = os.path.join(inc_dir, "Mouse")
        app_state.model.path = app_state.doc_path
        app_state.feed_line("IncrementalSave")
        m002 = os.path.join(inc_dir, "Mouse 002.narwhal")
        with open(m001, "rb") as _h:
            m001_after = _h.read()
        check(os.path.exists(m002) and m001_after == b"KEEP_M001",
              "IncrementalSave on extensionless path checks collisions against .narwhal",
              f"exists={os.path.exists(m002)} msg={last()!r}")

        # Exclusive publish never overwrites a file created after the initial collision probe.
        race_tmp = os.path.join(inc_dir, ".narwhal-race-tmp.narwhal")
        race_taken = os.path.join(inc_dir, "Race 002.narwhal")
        with open(race_tmp, "wb") as _h:
            _h.write(b"NEW_COPY")
        with open(race_taken, "wb") as _h:
            _h.write(b"CONCURRENT_EXISTING")
        try:
            pub = _fc._publish_exclusive(race_tmp, inc_dir, "Race 001.narwhal", "Race 002.narwhal")
        finally:
            if os.path.exists(race_tmp):
                os.unlink(race_tmp)
        with open(race_taken, "rb") as _h:
            race_taken_after = _h.read()
        with open(pub, "rb") as _h:
            pub_bytes = _h.read()
        check(os.path.basename(pub) == "Race 003.narwhal"
              and race_taken_after == b"CONCURRENT_EXISTING"
              and pub_bytes == b"NEW_COPY",
              "IncrementalSave exclusive publish retries instead of overwriting a concurrent file",
              f"pub={pub!r} taken={race_taken_after!r}")

        # .3dm IncrementalSave defers shadow capture to the published path (never the deleted temp).
        shadow_paths = []
        orig_shadow = app_state.model._mirror_shadow
        app_state.model._mirror_shadow = lambda p, v=8: shadow_paths.append(p)
        try:
            app_state.doc_path = os.path.join(inc_dir, "Part 001.3dm")
            app_state.model.path = app_state.doc_path
            app_state.feed_line("IncrementalSave")
        finally:
            app_state.model._mirror_shadow = orig_shadow
        part002 = os.path.join(inc_dir, "Part 002.3dm")
        check(os.path.exists(part002) and shadow_paths == [part002],
              ".3dm IncrementalSave records shadow capture only for the published target path",
              f"exists={os.path.exists(part002)} shadow_paths={shadow_paths!r}")

        # Missing DLL raises named NativeIncrementalSaveError (no Python fallback).
        prev_env = os.environ.get("NARWHAL_PURE_CORE")
        try:
            os.environ["NARWHAL_PURE_CORE"] = os.path.join(TMP, "missing_pure_core.dll")
            _np._reset_for_tests()
            missing_raised = False
            try:
                _np.next_incremental_save_name("A 001.narwhal", ())
            except _np.NativeIncrementalSaveError:
                missing_raised = True
            check(missing_raised,
                  "missing pure_core DLL raises NativeIncrementalSaveError (no fallback)")
        finally:
            if prev_env is None:
                os.environ.pop("NARWHAL_PURE_CORE", None)
            else:
                os.environ["NARWHAL_PURE_CORE"] = prev_env
            _np._reset_for_tests()
    finally:
        os.environ["NARWHAL3D_DATA_DIR"] = SUITE_DATA

    check(os.environ.get("NARWHAL3D_DATA_DIR") == SUITE_DATA,
          "every section hands the suite's own data folder back",
          repr(os.environ.get("NARWHAL3D_DATA_DIR")))

    # -- 17. the menus see the commands ----------------------------------------
    from narwhal3d import commands
    for key in ("save", "saveas", "incrementalsave", "new", "open", "exit"):
        check(commands.COMMANDS.get(key).__class__.__module__.endswith("file_commands"),
              f"the registry's {key!r} uses file_commands",
              f"{type(commands.COMMANDS.get(key))}")


try:
    run()
except Exception:  # noqa: BLE001
    results.append((False, "suite raised", traceback.format_exc()))
finally:
    filedialog.set_backend(None)
    shutil.rmtree(TMP, ignore_errors=True)

failed = [r for r in results if not r[0]]
for ok, label, detail in results:
    print(f"  {'PASS' if ok else 'FAIL'}  {label}" + (f"  -- {detail}" if not ok else ""))
print(f"\n{len(results) - len(failed)}/{len(results)} file-workflow checks passed")
if failed:
    raise SystemExit(1)
