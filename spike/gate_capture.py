"""Gate-only screenshot boundary; Python is required to query Blender's window API.

Rust owns X11 client selection, pixel capture and lossless PNG encoding. Normal
runs retain Blender's operator. Opted-in runs never fall back to black readback.
Equal-sized windows of the same process are deliberately refused as ambiguous.
"""
import os
import subprocess


def screenshot(bpy, *, filepath):
    if os.environ.get("NARWHAL_GATE_XIMAGE") != "1":
        return bpy.ops.screen.screenshot(filepath=filepath)
    helper = os.environ.get("NARWHAL_GATE_XIMAGE_HELPER")
    if not helper or not os.path.isabs(helper):
        raise RuntimeError("gate X-image capture requires an absolute helper path")
    window = bpy.context.window
    if window is None:
        raise RuntimeError("gate X-image capture requires a current Blender window")
    path = os.path.abspath(filepath)
    # Remove a stale successful image before invoking the fail-closed provider.
    if os.path.exists(path):
        os.unlink(path)
    subprocess.run([helper, str(os.getpid()), str(window.width), str(window.height), path],
                   check=True, timeout=20)
    if not os.path.isfile(path) or os.path.getsize(path) == 0:
        raise RuntimeError("gate X-image capture did not produce an image")
    return {'FINISHED'}
