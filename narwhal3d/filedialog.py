"""Native file dialogs and the "save changes?" question. **No `bpy`, no rhino3dm.**

the reference CAD application's Save / Save As / Open / New use the operating system's own dialogs. On
Windows uses the Rust ``platform_core`` ABI for Explorer-style native dialogs. On
Linux the same ABI asks the XDG desktop portal over D-Bus, so the desktop shows its own
chooser without running any host program; the portal has no yes/no/cancel question,
so on Linux that is an in-app Blender popup (``PENDING`` until answered). If nothing
answers, every function
answers ``UNAVAILABLE`` and the commands fall back to a command-line prompt for the
file name -- never to a silent default path.

Every function returns ``(status, value)``:

* ``OK``          -- the user answered; `value` is the path / "yes" / "no";
* ``CANCEL``      -- the user dismissed the dialog;
* ``UNAVAILABLE`` -- no dialog tool exists;
* ``PENDING``     -- (question only) the in-app popup is up; the replay gets the answer.

The backend is swappable (:func:`set_backend`) so the commands can be tested without a
desktop. A backend is any object with ``save(title, start, filters)``,
``open(title, start, filters)`` and ``ask(title, text)`` methods (or ``in_app = True``
for the popup question) returning the tuples
above.

The file choosers BLOCK, as a modal dialog does in the reference CAD application: the viewport waits until the user
answers.
"""
from __future__ import annotations

import os
import sys

OK = "ok"
CANCEL = "cancel"
UNAVAILABLE = "unavailable"
ERROR = "error"
PENDING = "pending"

#: (description, glob) -- what the reference CAD application's own dialog lists for a 3dm file
NARWHAL_3DM = (("the reference CAD application 3D Models", "*.3dm"),)


class _WindowsNative:
    """Delegation-only boundary; Win32 dialog behavior stays in Rust."""

    @staticmethod
    def _safe(result):
        from . import native_platform
        return (UNAVAILABLE, None) if result[0] == native_platform.ERROR else result

    def save(self, title, start, filters):
        from . import native_platform
        return self._safe(native_platform.save_file(title, start, filters))

    def open(self, title, start, filters):
        from . import native_platform
        return self._safe(native_platform.open_file(title, start, filters))

    def ask(self, title, text):
        from . import native_platform
        return self._safe(native_platform.ask_yes_no_cancel(title, text))


class _LinuxPortal:
    """Portal file choosers through ``platform_core``; the question is an in-app popup."""

    def _chooser(self, method, title, start, filters):
        from . import native_platform
        status, value = getattr(native_platform, method)(title, start, filters)
        if status in (native_platform.UNAVAILABLE, native_platform.ERROR):
            return UNAVAILABLE, None
        return status, value

    def save(self, title, start, filters):
        return self._chooser("save_file", title, start, filters)

    def open(self, title, start, filters):
        return self._chooser("open_file", title, start, filters)

    in_app = True        # the question is asked by `_in_app_ask`, never by a program


# The in-app question (Linux): a Blender popup cannot block, so asking returns
# ``PENDING`` and the caller's `replay` runs again once the user answers; that second
# call consumes the answer. `_prompter(title, text, buttons, detail)` opens the popup (set by ``ui``).
_prompter = None
_waiting = {}      # (title, text) -> [replay, ...] while the popup is up
_answers = {}      # (title, text) -> (status, value) during the replays only


def set_prompter(prompter):
    """``prompter(title, text, buttons, detail) -> bool`` opens the in-app popup; ``None`` removes it."""
    global _prompter
    _prompter = prompter
    if prompter is None:
        _waiting.clear()


def _in_app_ask(title, text, buttons, detail):
    key = (title, text)
    if key in _waiting:
        return PENDING, None
    if _prompter is None or not _prompter(title, text, buttons, detail):
        return UNAVAILABLE, None
    _waiting[key] = []
    return PENDING, None


def answer(title, text, status, value=None):
    """The popup's answer: run the waiting replays, which consume it. A question
    nobody is waiting for (already answered) is ignored and returns False."""
    key = (title, text)
    replays = _waiting.pop(key, None)
    if replays is None:
        return False
    _answers[key] = (status, value)
    try:
        for replay in replays:
            replay()
    finally:
        # never let a stale answer settle a later, unrelated question
        _answers.pop(key, None)
    return True


_backend = None
_backend_chosen = False


def set_backend(backend):
    """Use `backend` for every dialog (tests). ``None`` restores auto-detection."""
    global _backend, _backend_chosen
    _backend = backend
    _backend_chosen = backend is not None


def headless():
    """True when there is no user to answer a dialog.

    `blender -b` (every headless suite, every scripted run) has no UI. A dialog
    opened from there either pops up on someone's desktop and blocks the run, or
    exits immediately as a cancellation, silently turning a scripted `Open` into a no-op. `NARWHAL3D_NO_DIALOGS=1` forces the same for any
    other scripted use.
    """
    if os.environ.get("NARWHAL3D_NO_DIALOGS"):
        return True
    bpy = sys.modules.get("bpy")
    try:
        return bool(bpy is not None and bpy.app.background)
    except Exception:  # noqa: BLE001
        return False


def backend():
    """The dialog tool in use, or None when there is none (or no one to ask)."""
    global _backend, _backend_chosen
    if _backend_chosen:
        return _backend
    if headless():
        # not cached: the same process may later have a window
        return None
    _backend_chosen = True
    if sys.platform == "win32":
        _backend = _WindowsNative()
        return _backend
    _backend = _LinuxPortal()
    return _backend


def ask_save_path(title, start, filters=NARWHAL_3DM):
    b = backend()
    return b.save(title, start, filters) if b is not None else (UNAVAILABLE, None)


def ask_open_path(title, start, filters=NARWHAL_3DM):
    b = backend()
    return b.open(title, start, filters) if b is not None else (UNAVAILABLE, None)


def ask_yes_no_cancel(title, text, replay=None, buttons=("Yes", "No"), detail=""):
    """Yes/No/Cancel. ``PENDING`` means an in-app popup is up: `replay` (required to
    get the answer) is called once it is answered, and asks again to receive it.
    `buttons` label the in-app popup's Yes and No; `detail` is its smaller second line."""
    key = (title, text)
    if key in _answers:
        return _answers[key]
    b = backend()
    if b is None:
        return UNAVAILABLE, None
    if not getattr(b, "in_app", False):
        return b.ask(title, text)
    if replay is None:               # nobody could receive the answer
        return UNAVAILABLE, None
    status, value = _in_app_ask(title, text, buttons, detail)
    if status == PENDING:
        _waiting[(title, text)].append(replay)
    return status, value


def unavailable_hint():
    if sys.platform == "win32":
        return "No native Windows file dialog is available -- type the file name."
    return "No file dialog is available (desktop portal) -- type the file name."


def start_dir(path=None):
    """Where a dialog should open: the current file's folder, else the home folder."""
    if path:
        d = os.path.dirname(os.path.abspath(path))
        if os.path.isdir(d):
            return d
    return os.path.expanduser("~")
