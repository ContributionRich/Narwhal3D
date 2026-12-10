"""Save-time file previews: render the document like a Library tile, let Rust store it.

The preview is the Library thumbnail render (`library_geometry._thumbnail`): an isolated
scene, an orthographic camera fitted to the visible objects' projected display bounds,
256x256. A raw viewport screenshot is used only when that render declines, and the reason
is logged. Python only because both are Blender render/operator calls that exist solely
inside the host process. Decoding, scaling, encoding and writing the
openNURBS preview record are Rust (`narwhal-document-core embed-preview`).

A preview never blocks or fails a save: any failure omits it and is logged.
"""
from __future__ import annotations

import os
import sys
import tempfile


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


def _render(model, folder):
    """PNG of the visible objects framed like a Library thumbnail, or None if empty."""
    import rhino3dm as r3
    from . import library_geometry
    items = [item for item in model.file.Objects if _visible(model, item)
             and not isinstance(item.Geometry, (r3.Point, r3.PointCloud))]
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
