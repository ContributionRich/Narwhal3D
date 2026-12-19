"""Background-Blender suite driving real ui.set_display_mode on a real VIEW_3D space (#65).

Run: tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
         --python spike/test_display_modes_blender.py
"""
from __future__ import annotations

import os
import sys

import bpy

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

from narwhal3d import native_display_modes, ui, views  # noqa: E402

checks = 0
failures = []


def check(ok, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")
    if not ok:
        failures.append(label)


area = next((a for a in bpy.context.screen.areas if a.type == "VIEW_3D"), None)
check(area is not None, "factory-startup screen provides a real VIEW_3D area")
if area is None:
    sys.exit(1)

space = next((s for s in area.spaces if s.type == "VIEW_3D"), None)
check(space is not None, "VIEW_3D area provides a real SpaceView3D")
if space is None:
    sys.exit(1)

print("-- views.DISPLAY_MODES is derived from Rust catalog --")
cat = native_display_modes.catalog()
check(
    tuple((p.name, p.shortcut, p.implemented, p.shading) for p in cat) == views.DISPLAY_MODES,
    "views.DISPLAY_MODES matches native_display_modes.catalog() verbatim",
)

print("\n-- real ui.set_display_mode transitions on real Blender VIEW_3D --")
transitions = (
    "Shaded",
    "Ghosted",
    "Wireframe",
    "Ghosted",
    "Rendered",
    "Ghosted",
    "Shaded",
    "Rendered",
    "Wireframe",
    "Diffuse",
    "Chrome",
    "Zebra",
    "Curvature",
    "Min Radius",
    "Shaded",
)
for idx, mode in enumerate(transitions):
    ok, msg = ui.set_display_mode(area, mode)
    got_area = ui.display_mode_of(area)
    got_space = ui.display_mode_of_space(space)
    sh = space.shading
    ov = space.overlay
    if mode == "Ghosted":
        state_ok = (
            sh.type == "SOLID"
            and bool(sh.show_xray) is True
            and abs(float(sh.xray_alpha) - 0.5) < 1e-6
            and sh.color_type == "TEXTURE"
            and bool(ov.show_wireframes) is True
            and abs(float(ov.wireframe_threshold) - 0.0) < 1e-6
        )
    elif mode == "Shaded":
        state_ok = (
            sh.type == "SOLID"
            and bool(sh.show_xray) is False
            and abs(float(sh.xray_alpha) - 1.0) < 1e-6
            and sh.color_type == "TEXTURE"
            and bool(ov.show_wireframes) is True
            and abs(float(ov.wireframe_threshold) - 0.0) < 1e-6
        )
    elif mode == "Rendered":
        state_ok = (
            sh.type == "SOLID"
            and bool(sh.show_xray) is False
            and sh.color_type == "SINGLE"
            and bool(ov.show_wireframes) is False
        )
    elif mode in ("Diffuse", "Chrome", "Zebra", "Curvature", "Min Radius"):
        state_ok = (
            sh.type == "SOLID"
            and sh.light == "FLAT"
            and bool(sh.show_xray) is False
            and sh.color_type == "SINGLE"
            and bool(ov.show_wireframes) is False
        )
    else:  # Wireframe
        state_ok = (
            sh.type == "WIREFRAME"
            and bool(sh.show_xray) is False
            and bool(ov.show_wireframes) is False
            and abs(float(ov.wireframe_threshold) - 1.0) < 1e-6
        )
    check(
        ok and got_area == mode and got_space == mode and state_ok,
        f"step {idx}: set_display_mode({mode!r}) -> ok={ok}, area={got_area!r}, "
        f"space={got_space!r}, type={sh.type}, xray={sh.show_xray}, alpha={sh.xray_alpha:.3f}",
    )

print("\n-- unbuilt and unknown modes refuse without mutating the real VIEW_3D space --")
ok, _ = ui.set_display_mode(area, "Ghosted")
check(ok and ui.display_mode_of(area) == "Ghosted", "precondition viewport is Ghosted")
for unbuilt, want_name in (
    ("X-Ray", "X-Ray"),
    ("XRay", "X-Ray"),
    ("Monochrome", "Monochrome"),
    ("Technical", "Technical"),
):
    ok_ref, msg_ref = ui.set_display_mode(area, unbuilt)
    check(
        (not ok_ref)
        and "not implemented yet" in msg_ref
        and want_name in msg_ref
        and ui.display_mode_of(area) == "Ghosted"
        and bool(space.shading.show_xray) is True,
        f"refuse unbuilt {unbuilt!r} without mutation ({msg_ref})",
    )

ok_unk, msg_unk = ui.set_display_mode(area, "NotARealMode")
check(
    (not ok_unk)
    and "unknown display mode" in msg_unk
    and ui.display_mode_of(area) == "Ghosted",
    f"refuse unknown display mode without mutation ({msg_unk})",
)

print("\n-- Pictures keep unlit paint in Ghosted, Shaded, Rendered; excluded in Wireframe --")
me = bpy.data.meshes.new("GhostedPictureMesh")
me.from_pydata([(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0)], [], [(0, 1, 2, 3)])
pic_ob = bpy.data.objects.new("GhostedPictureObj", me)
pic_ob["narwhal_picture"] = True
bpy.context.collection.objects.link(pic_ob)

for mode, want_included in (
    ("Shaded", True),
    ("Ghosted", True),
    ("Rendered", True),
    ("Wireframe", False),
    ("Ghosted", True),
):
    ok_m, _ = ui.set_display_mode(area, mode)
    pics = ui.rendered_picture_objects(space)
    included = pic_ob in pics
    check(
        ok_m and included is want_included,
        f"rendered_picture_objects in {mode}: included={included} (expected {want_included})",
    )

print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    for failure in failures:
        print("FAIL:", failure)
    sys.exit(1)
print("DISPLAY MODES BLENDER (#65) PASSED")
