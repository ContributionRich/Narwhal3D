"""Register the Narwhal 3D add-on inside the embedded runtime.

The native startup entry (``native/startup`` in the welcome) has already admitted the
native cores, resolved the launch document and set the environment. What remains needs
the embedded interpreter; see ``docs/NATIVE_STARTUP.md``.
"""
import os
import sys

import bpy

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)


def _report_presentation_backend():
    """Describe the actual non-deferred backend; this is not a layout-ready signal."""
    if bpy.app.background:
        return
    try:
        import gpu
        backend = gpu.platform.backend_type_get()
    except Exception as exc:
        print(f"[narwhal3d] presentation backend unavailable: {type(exc).__name__}", file=sys.stderr, flush=True)
        return
    if backend == "METAL":
        print("[narwhal3d] continuous presentation backend: METAL", file=sys.stderr, flush=True)


def _presentation_watchdog():
    """Reveal a diagnostic-capable window if layout startup never signals readiness."""
    if (os.environ.get("NARWHAL3D_DEFER_FIRST_PRESENT") == "1"
            and os.environ.get("NARWHAL3D_UI_READY") != "1"):
        print("[narwhal3d] presentation watchdog releasing incomplete UI",
              file=sys.stderr, flush=True)
        os.environ["NARWHAL3D_PRESENT_WATCHDOG"] = "1"
        screen = getattr(bpy.context, "screen", None)
        for area in getattr(screen, "areas", ()):
            area.tag_redraw()
    return None


_WELCOME_STATE = {"tries": 0, "lines": None}
_WELCOME_UNITS = frozenset({"Millimeters", "Centimeters", "Meters", "Inches", "Feet"})


def _welcome_request(state=None):
    """Consume one atomic request from the native welcome window.

    The welcome paints before Blender's layout is ready, so requests that need application
    state stay in this timer closure after their atomic file has been removed. This bridge must
    remain Python because only Blender's process can feed its UI command state machine.
    """
    if state is None:
        state = _WELCOME_STATE
    path = os.environ.get("NARWHAL3D_WELCOME_REQUEST")
    if not path:
        return None
    closed = os.path.splitext(path)[0] + ".closed"
    # A later click replaces an earlier pending choice until the UI is ready. The request
    # file is atomic, so reading it first on every timer tick makes the user's final choice win.
    if os.path.isfile(path):
        claimed = path + ".reading"
        try:
            # Claim by rename before opening. A newer atomic publication can then occupy the
            # original pathname and survive for the next tick instead of being unlinked here.
            os.replace(path, claimed)
            with open(claimed, encoding="utf-8") as stream:
                state["lines"] = stream.read().splitlines()
        except OSError as exc:
            print(f"[narwhal3d] welcome request will retry: {exc!r}",
                  file=sys.stderr, flush=True)
            return 0.1
        finally:
            try:
                os.remove(claimed)
            except OSError:
                pass
    elif state["lines"] is None:
        if os.path.isfile(closed):
            os.remove(closed)
            return None
        return 0.1
    lines = state["lines"] or []
    action = lines[0] if lines else ""
    if action == "open" and len(lines) > 1:
        result = _open_launch_file(lines[1])
        if result is not None:
            return result
        state["lines"] = None
        if os.path.isfile(closed):
            os.remove(closed)
            return None
        return 0.1
    if action in {"open-dialog", "new"}:
        if os.environ.get("NARWHAL3D_UI_READY") != "1":
            return 0.1
        from narwhal3d.state import app_state
        if action == "open-dialog":
            app_state.feed_line("Open")
        else:
            unit = lines[1] if len(lines) > 1 else "Millimeters"
            if unit not in _WELCOME_UNITS:
                print(f"[narwhal3d] welcome refused unknown unit {unit!r}",
                      file=sys.stderr, flush=True)
                state["lines"] = None
                return 0.1
            # Use the real command paths. New may be cancelled to protect unsaved work, so only
            # apply units and a clean baseline after it actually replaces the document model.
            previous_model = app_state.model
            app_state.feed_line("New")
            if app_state.model is previous_model:
                state["lines"] = None
                return 0.1
            app_state.feed_line("-Units")
            app_state.feed_line(unit)
            app_state.mark_saved()
    state["lines"] = None
    if os.path.isfile(closed):
        os.remove(closed)
        return None
    return 0.1


def _session_only_preferences():
    """Keep our preference tweaks in-session.

    `use_preferences_save` defaults to True, which would write our theme and view
    changes into the user's real Blender config on exit. This app must not modify
    a Blender install the user may also use directly.
    """
    try:
        bpy.context.preferences.use_preferences_save = False
    except Exception as exc:  # noqa: BLE001
        print(f"[narwhal3d] could not pin preferences to session-only: {exc!r}")


def _suppress_splash():
    """No Blender splash screen — this is supposed to be its own app.

    There is no 'close splash' operator (only `wm.splash` / `wm.splash_about` to
    open it), so the only lever is the preference, set before the first draw.
    """
    try:
        bpy.context.preferences.view.show_splash = False
    except Exception as exc:  # noqa: BLE001
        print(f"[narwhal3d] could not suppress splash: {exc!r}")


def _clear_default_scene():
    """Remove Blender's default cube/light/camera so we open on an empty model."""
    for ob in list(bpy.data.objects):
        bpy.data.objects.remove(ob, do_unlink=True)


def _configure_units():
    """the reference CAD application defaults: millimeters, no unit scaling surprises."""
    try:
        scene = bpy.context.scene
        scene.unit_settings.system = "METRIC"
        scene.unit_settings.length_unit = "MILLIMETERS"
    except Exception as exc:  # noqa: BLE001
        print(f"[narwhal3d] unit setup skipped: {exc!r}")


def _hide_blender_chrome():
    """Reduce Blender-isms: no overlays we don't want, CAD-friendly navigation."""
    for area in bpy.context.screen.areas:
        if area.type != "VIEW_3D":
            continue
        for space in area.spaces:
            if space.type != "VIEW_3D":
                continue
            # the reference CAD application shows a construction plane grid, not Blender's floor+axes combo
            overlay = space.overlay
            overlay.show_cursor = False
            overlay.show_text = False
            overlay.show_stats = False
            # CAD users expect no navigation-gizmo clutter.
            # (Do NOT set view_perspective here: setup_viewports() assigns each
            # pane its own mode -- the Perspective pane must stay PERSP.)
            space.show_gizmo_navigate = False


def _open_launch_file(path, tries=[0]):
    """Open the desktop-supplied file once the application UI is ready.

    `Open` replaces the model and rebuilds the display, so it must run after the add-on's
    viewport state machine has finished laying out the four panes. Otherwise the panes
    are built over a document that was opened too early. Polls every 0.25 s until it is
    done, then gives up waiting after ~30 s, or at once with no window (`-b`), and opens
    anyway rather than silently not opening.
    """
    tries[0] += 1
    try:
        from narwhal3d import ui

        screen = getattr(bpy.context, "screen", None)
        panes = [a for a in screen.areas if a.type == "VIEW_3D"] if screen else []
        ready = len(panes) >= 4 and not getattr(ui, "_viewports_in_progress", False)
    except Exception:  # noqa: BLE001
        ready = False
        screen = None
    if not ready and screen is not None and tries[0] < 120:
        return 0.25
    from narwhal3d.state import app_state

    print(f"[narwhal3d] opening {path}")
    try:
        app_state.feed_line(f'Open "{path}"')
    except Exception as exc:  # noqa: BLE001
        print(f"[narwhal3d] could not open {path}: {exc!r}")
    return None


def _launch_file():
    """The document resolved by the native startup entry (docs/NATIVE_STARTUP.md), or None."""
    protocol = os.environ.get("NARWHAL3D_STARTUP_PROTOCOL")
    if protocol == "1":
        return os.environ.get("NARWHAL3D_STARTUP_OPEN") or None
    if protocol is not None or "--" in sys.argv[:-1]:
        print(f"[narwhal3d] launch file not opened: no native startup hand-over "
              f"(protocol {protocol!r})", file=sys.stderr, flush=True)
    return None


def _update_exit_request():
    """Bridge to Blender's normal Exit command; Rust owns update policy."""
    base = os.path.splitext(os.environ["NARWHAL3D_WELCOME_REQUEST"])[0]
    try:
        os.remove(base + ".restart")
    except FileNotFoundError:
        return 0.2
    from narwhal3d import file_commands
    from narwhal3d.state import app_state

    quit_application = file_commands.quitter
    if not callable(quit_application) or app_state.active_command is not None:
        with open(base + ".restart-declined", "x", encoding="ascii"):
            pass
        return 0.2

    def declined():
        # Completion notification, not the return string of a pending command.
        with open(base + ".restart-declined", "x", encoding="ascii"):
            pass

    def approved_quit():
        with open(base + ".restart-approved", "x", encoding="ascii"):
            pass
        try:
            quit_application()
        except Exception:
            os.remove(base + ".restart-approved")
            raise

    try:
        message = file_commands.request_exit(on_ready=approved_quit, on_cancel=declined)
        app_state.log(message)
    except Exception as exc:
        # No queued callback can claim approval after a failed request.
        if not os.path.exists(base + ".restart-declined"):
            declined()
        app_state.log(f"Update restart cancelled: {exc}")
    return 0.2


def main():
    # Source-script launches use the same v4 strip as the desktop launcher. The
    # patched runtime re-evaluates global-area sizes during layout refresh.
    os.environ.setdefault('NARWHAL3D_STATUSBAR_HEIGHT', '37')
    # Register before any optional setup: if later bootstrap code fails, the event loop
    # still reveals a diagnostic-capable window instead of leaving an invisible process.
    _report_presentation_backend()
    if os.environ.get("NARWHAL3D_DEFER_FIRST_PRESENT") == "1":
        bpy.app.timers.register(_presentation_watchdog, first_interval=9.0)
    if os.environ.get("NARWHAL3D_WELCOME_REQUEST"):
        bpy.app.timers.register(_welcome_request, first_interval=0.1)
        bpy.app.timers.register(_update_exit_request, first_interval=0.2)
    _session_only_preferences()
    _suppress_splash()
    _clear_default_scene()
    _configure_units()

    import narwhal3d

    # Registration applies the CAD workspace theme and builds the command bar via a timer.
    narwhal3d.register()
    from narwhal3d import automation_host
    from narwhal3d.state import app_state

    automation_host.attach_inherited(app_state, os.environ.get("NARWHAL3D_VERSION", ""))

    # Chrome tweaks must run after the add-on has reshaped the layout.
    def _late():
        try:
            _hide_blender_chrome()
        except Exception as exc:  # noqa: BLE001
            print(f"[narwhal3d] chrome setup skipped: {exc!r}")
        return None

    bpy.app.timers.register(_late, first_interval=0.3)

    # A file passed by the desktop (`narwhal3d.sh %f`) or command line, resolved natively.
    path = _launch_file()
    if path:
        bpy.app.timers.register(lambda: _open_launch_file(path), first_interval=0.5)
    print("[narwhal3d] Narwhal 3D session ready")


if __name__ == "__main__":
    main()
