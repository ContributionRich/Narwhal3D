"""Focused adapter & fail-closed tests for Rust viewport navigation and view math (#367)."""
import importlib.util
import math
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]


def _load(name, relpath):
    spec = importlib.util.spec_from_file_location(name, ROOT / relpath)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


nav = _load("_test_navigate_367", "narwhal3d/navigate.py")
native_nav = nav._native_nav

# Documented 16-row RMB table (derived from navigate.py docstring table)
_RMB_TABLE = [
    (False, False, False, False, "pan"),
    (False, False, False, True, "dolly"),
    (False, False, True, False, "pan"),
    (False, False, True, True, "tilt"),
    (False, True, False, False, "zoom"),
    (False, True, False, True, "rotate_camera"),
    (False, True, True, False, "rotate"),
    (False, True, True, True, "lens"),
    (True, False, False, False, "rotate"),
    (True, False, False, True, "dolly"),
    (True, False, True, False, "pan"),
    (True, False, True, True, "tilt"),
    (True, True, False, False, "zoom"),
    (True, True, False, True, "rotate_camera"),
    (True, True, True, False, "rotate"),
    (True, True, True, True, "lens"),
]
for persp, ctrl, shift, alt, expected in _RMB_TABLE:
    got = nav.rmb_action(persp, ctrl=ctrl, shift=shift, alt=alt)
    assert got == expected, (persp, ctrl, shift, alt, got, expected)

assert nav.blender_op("rotate") == "view3d.rotate"
assert nav.blender_op("pan") == "view3d.move"
assert nav.blender_op("zoom") == "view3d.zoom"
assert nav.blender_op("dolly") == "view3d.dolly"
for unimpl in ("tilt", "lens", "rotate_camera", "none", "unknown"):
    assert nav.blender_op(unimpl) is None
    assert not nav.is_implemented(unimpl)
for impl in ("rotate", "pan", "zoom", "dolly"):
    assert nav.is_implemented(impl)

# MMB modes & messages
assert nav.mmb_action("Pan") == "pan"
assert nav.mmb_action("Pan", alt=True) == "rotate"
assert nav.mmb_action("Pan", shift=True) == "rotate"
assert nav.mmb_action("Pan", ctrl=True) == "zoom"
assert nav.mmb_action("Rotate") == "rotate"
assert nav.mmb_action("Rotate", shift=True) == "pan"
assert nav.mmb_action("Rotate", ctrl=True) == "zoom"
assert nav.mmb_action("Swap pan and zoom") == "rotate"
assert nav.mmb_action("Swap pan and zoom", ctrl=True) == "pan"
assert nav.mmb_action("Swap pan and zoom", shift=True) == "zoom"
assert nav.mmb_action("Popup this Toolbar") == "none"
assert nav.mmb_action("bogus") == "none"
assert nav.mmb_message("Pan") is None
assert "not implemented yet" in nav.mmb_message("Popup this Toolbar")
assert "not a supported" in nav.mmb_message("bogus")

# Scroll & competitors
assert nav.scroll_action() == "zoom"
assert nav.scroll_action(alt=True) == "dolly"
assert nav.is_rmb_competitor("3D View", "transform.translate")
assert nav.is_rmb_competitor("Object Mode", "wm.call_menu")
assert not nav.is_rmb_competitor("3D View", "view3d.rotate")

# Drag threshold & context-menu delay (using Rust-owned defaults)
assert nav.DEFAULT_CONTEXT_MENU_DELAY_MS == 250
assert nav.RMB_DRAG_THRESHOLD_PX == 4.0
assert nav.BLENDER_OP["rotate"] == "view3d.rotate" and nav.BLENDER_OP["tilt"] is None
assert len(nav.RMB_COMPETITORS) == 5 and nav.MMB_MODES[0] == "Pan" and nav.DEFAULT_MMB_MODE == "Pan"
assert nav.rmb_release_action(100.0, 2.0) == "enter"
assert nav.rmb_release_action(250.0, 4.0) == "menu"
assert nav.rmb_release_action(500.0, 4.1) == "drag"
assert nav.rmb_release_action(0.0, 0.0, delay_ms=0.0) == "menu"
moved, is_drag = native_nav.rmb_move_step(10.0, 10.0, 13.0, 14.0, 0.0)
assert abs(moved - 5.0) < 1e-12 and is_drag
# Out-and-back drag must preserve max travel and never be misclassified as a click
m_out, d_out = native_nav.rmb_move_step(100.0, 100.0, 120.0, 100.0, 0.0)
assert abs(m_out - 20.0) < 1e-12 and d_out
m_back, d_back = native_nav.rmb_move_step(100.0, 100.0, 100.0, 100.0, m_out)
assert abs(m_back - 20.0) < 1e-12 and d_back
assert nav.rmb_release_action(50.0, m_back) == "drag"
assert nav.rmb_release_action(500.0, m_back) == "drag"
assert native_nav.validate_context_menu_delay_ms(0) == 0
assert native_nav.validate_context_menu_delay_ms(-1) is None

# View math & scene extent
assert native_nav.quat_to_label((1.0, 0.0, 0.0, 0.0), "ORTHO") == "Top"
assert native_nav.quat_to_label((-0.7071, -0.7071, 0.0, 0.0), "ORTHO") == "Front"
assert native_nav.quat_to_label((0.5, 0.5, 0.5, 0.5), "PERSP") == "Perspective"
assert native_nav.quat_to_label((0.9, 0.1, 0.1, 0.1), "ORTHO") == "Custom"
cs, ce = native_nav.clip_range_for(10.0, (300.0, 400.0, 0.0), 50.0, (0.0, 0.0, 0.0))
assert abs(cs - 0.1) < 1e-12 and abs(ce - 2240.0) < 1e-12
assert not native_nav.clip_range_needs_update(1.0, 1000.0, 0.5, 2000.0)
assert native_nav.clip_range_needs_update(1.0, 2001.0, 1.0, 1000.0)
d = native_nav.zoom_1to1_distance(1920, 1080, 1.0, 96.0, 50.0, 36.0)
assert abs(d - 12700.0 / 36.0) < 1e-11
px0, _ = native_nav.project_ortho_point(0.0, 0.0, 0.0, 1920, 1080, d, 50.0, 36.0)
px1, _ = native_nav.project_ortho_point(25.4, 0.0, 0.0, 1920, 1080, d, 50.0, 36.0)
assert abs((px1 - px0) - 96.0) < 1e-9
assert native_nav.zoom_1to1_distance(float("nan"), 1080, 1.0, 96.0, 50.0, 36.0) == 31.494
try:
    native_nav.zoom_1to1_distance(float("inf"), 1080, 1.0, 96.0, 50.0, 36.0, strict=True)
    raise AssertionError("strict=True must reject inf")
except ValueError:
    pass
assert abs(native_nav.pixels_per_unit_from_points((0, 0, 0), (3, 4, 0), 100.0) - 20.0) < 1e-12
center, radius = native_nav.scene_extent_from_boxes(10.0, [-20.0, -5.0, 0.0], [40.0, 15.0, 10.0])
assert center == (10.0, 2.5, 0.0)
assert abs(radius - 0.5 * math.sqrt(60.0**2 + 25.0**2 + 20.0**2)) < 1e-12

# Fail-closed check when NARWHAL_UI_CORE_LIBRARY is missing
env = dict(os.environ)
env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_ui_core_367.dll")
proc = subprocess.run(
    [sys.executable, "-I", "-B", "-c",
     "import importlib.util, sys; "
     f"s=importlib.util.spec_from_file_location('n', {str(ROOT / 'narwhal3d/navigate.py')!r}); "
     "m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.rmb_action(True)"],
    env=env, capture_output=True, text=True, check=False,
)
assert proc.returncode != 0 and "RuntimeError" in proc.stderr, (proc.returncode, proc.stderr)
print("OK: test_ui_navigate_views passed")
