"""Real-host GUI test driving RMB drag and MMB drag in a live viewport (#367).

Uses real Window.event_simulate events via the shared GUI launcher (`--launch`)
and asserts the resulting rv3d view_rotation / view_location changes.
"""
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
import time
import traceback

ROOT = Path(__file__).resolve().parents[1]
OUT = Path(os.environ.get("HARNESS_OUT") or os.environ.get("VISIBILITY_07_OUTPUT")
           or tempfile.mkdtemp(prefix="nav-views-gui-"))
if __name__ == "__main__" and "--launch" in sys.argv:
    from test_ui_core_popup_gui import launch
    raise SystemExit(launch(Path(__file__).resolve()))

START = time.monotonic()
RESULT = {"status": "running", "checks": [], "facts": {}, "error": None}
FINISH_LOCK = threading.Lock()
WITNESS = "RMB and MMB drags in real viewports change perspective rotation and parallel location"


def check(ok, label):
    RESULT["checks"].append({"ok": bool(ok), "label": label})
    print("NAV_VIEWS_GUI", "PASS" if ok else "FAIL", label, flush=True)
    if not ok:
        raise AssertionError(label)


def finish(code, error=None):
    if not FINISH_LOCK.acquire(blocking=False):
        os._exit(1)
    RESULT.update(
        status="failed" if code else "passed",
        error=error,
        elapsed_s=round(time.monotonic() - START, 2),
        witness=WITNESS,
    )
    try:
        OUT.mkdir(parents=True, exist_ok=True)
        (OUT / "result.json").write_text(json.dumps(RESULT, indent=2, default=str))
        print("NAV_VIEWS_GUI_RESULT " + json.dumps(RESULT, default=str), flush=True)
    finally:
        sys.stdout.flush()
        sys.stderr.flush()
        os._exit(code)


def window():
    return bpy.context.window_manager.windows[0]


def send(kind, value, x, y):
    window().event_simulate(type=kind, value=value, x=round(x), y=round(y))


def drag_button(button, x0, y0, dx, dy):
    window().cursor_warp(round(x0), round(y0))
    send("MOUSEMOVE", "NOTHING", x0, y0)
    yield 0.12
    send(button, "PRESS", x0, y0)
    yield 0.08
    for step in range(1, 7):
        t = step / 6.0
        send("MOUSEMOVE", "NOTHING", x0 + dx * t, y0 + dy * t)
        yield 0.04
    send(button, "RELEASE", x0 + dx, y0 + dy)
    yield 0.2


def quat_delta(a, b):
    d1 = sum(abs(x - y) for x, y in zip(a, b))
    d2 = sum(abs(x + y) for x, y in zip(a, b))
    return min(d1, d2)


def vec_delta(a, b):
    return sum((x - y) ** 2 for x, y in zip(a, b)) ** 0.5


def run():
    deadline = time.monotonic() + 45
    while not (os.environ.get("NARWHAL3D_UI_READY") == "1"
               and not ui._viewports_in_progress and ui._viewport_count() == 4):
        check(time.monotonic() < deadline, "four-pane layout ready within 45s")
        yield 0.2
    areas = list(ui._view3d_areas())
    persp_area = next((a for a in areas if ui._view3d_space(a).region_3d.is_perspective), None)
    ortho_area = next((a for a in areas if not ui._view3d_space(a).region_3d.is_perspective), None)
    check(persp_area is not None, "perspective viewport is present")
    check(ortho_area is not None, "parallel viewport is present")

    # 1. RMB drag in Perspective pane rotates view_rotation
    p_reg = next(r for r in persp_area.regions if r.type == "WINDOW")
    p_rv3d = ui._view3d_space(persp_area).region_3d
    rot_before = tuple(p_rv3d.view_rotation)
    cx, cy = p_reg.x + p_reg.width * 0.5, p_reg.y + p_reg.height * 0.5
    yield from drag_button("RIGHTMOUSE", cx, cy, 60.0, 25.0)
    rot_after = tuple(p_rv3d.view_rotation)
    RESULT["facts"]["persp_rmb_rot_delta"] = quat_delta(rot_before, rot_after)
    check(RESULT["facts"]["persp_rmb_rot_delta"] > 1e-3,
          "RMB drag in perspective viewport rotates view_rotation")

    # 2. RMB drag in Parallel pane pans view_location without rotating
    o_reg = next(r for r in ortho_area.regions if r.type == "WINDOW")
    o_rv3d = ui._view3d_space(ortho_area).region_3d
    o_rot_before = tuple(o_rv3d.view_rotation)
    o_loc_before = tuple(o_rv3d.view_location)
    ox, oy = o_reg.x + o_reg.width * 0.5, o_reg.y + o_reg.height * 0.5
    yield from drag_button("RIGHTMOUSE", ox, oy, 60.0, 25.0)
    o_rot_after = tuple(o_rv3d.view_rotation)
    o_loc_after = tuple(o_rv3d.view_location)
    RESULT["facts"]["ortho_rmb_loc_delta"] = vec_delta(o_loc_before, o_loc_after)
    RESULT["facts"]["ortho_rmb_rot_delta"] = quat_delta(o_rot_before, o_rot_after)
    check(RESULT["facts"]["ortho_rmb_loc_delta"] > 1e-3,
          "RMB drag in parallel viewport pans view_location")
    check(RESULT["facts"]["ortho_rmb_rot_delta"] < 1e-4,
          "RMB drag in parallel viewport preserves view_rotation")

    # 3. MMB drag (default Pan mode) pans view_location
    mmb_loc_before = tuple(o_rv3d.view_location)
    yield from drag_button("MIDDLEMOUSE", ox, oy, -50.0, 20.0)
    mmb_loc_after = tuple(o_rv3d.view_location)
    RESULT["facts"]["mmb_pan_loc_delta"] = vec_delta(mmb_loc_before, mmb_loc_after)
    check(RESULT["facts"]["mmb_pan_loc_delta"] > 1e-3,
          "MMB drag in default Pan mode pans view_location")


def tick():
    try:
        with bpy.context.temp_override(window=window()):
            return next(STEPS)
    except StopIteration:
        finish(0)
    except BaseException:
        finish(1, traceback.format_exc())


threading.Thread(target=lambda: (time.sleep(120), finish(1, "120s watchdog expired")),
                 daemon=True).start()
try:
    override = os.environ.get("NARWHAL3D_SETTINGS_FILE", "")
    check(bool(override), "require disposable preferences before bootstrap")
    settings = Path(override).expanduser()
    check(settings.is_absolute()
          and settings.resolve().is_relative_to(Path(tempfile.gettempdir()).resolve())
          and not settings.is_symlink(), "refuse non-temporary/symlink settings")
    check("narwhal3d" not in sys.modules and not os.environ.get("NARWHAL3D_UI_READY"),
          "test must precede bootstrap")
    check(os.environ.get("NARWHAL3D_DEFER_FIRST_PRESENT") == "1",
          "require deferred launch environment")
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(ROOT))
    import bpy
    from narwhal3d import ui
    check(not bpy.app.background, "real GUI required")
    STEPS = run()
    bpy.app.timers.register(tick, first_interval=0.1)
except BaseException:
    finish(1, traceback.format_exc())
