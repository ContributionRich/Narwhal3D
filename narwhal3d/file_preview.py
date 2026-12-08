"""Save-time file previews: capture the active viewport, let Rust store it.

Python only because the capture is a Blender operator (`screen.screenshot_area`) that
exists solely inside the host process. Decoding, scaling, encoding and writing the
openNURBS preview record are Rust (`narwhal-document-core embed-preview`).

A preview never blocks or fails a save: any failure omits it and is logged.
"""
from __future__ import annotations

import os
import sys
import tempfile


def _capture(model, folder):
    """PNG of the active viewport when `model` is the displayed document, else None."""
    try:
        import bpy
    except ImportError:
        return None
    from . import ui
    app = getattr(ui, "app_state", None)
    if bpy.app.background or app is None or getattr(app, "model", None) is not model:
        return None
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


def attach(document, model) -> bool:
    """Store a viewport preview in the just-written 3dm `document`. Never raises."""
    try:
        with tempfile.TemporaryDirectory(prefix="narwhal-preview-") as folder:
            capture = _capture(model, folder)
            if capture is None:
                return False
            from . import native_document
            native_document.embed_preview(document, capture)
            return True
    except Exception as exc:  # noqa: BLE001 -- a preview must never cost the user a save
        print(f"[narwhal3d] preview image omitted from {os.path.basename(os.fspath(document))}: "
              f"{exc}", file=sys.stderr)
        return False
