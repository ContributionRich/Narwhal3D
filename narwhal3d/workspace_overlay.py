"""Window-overlay coordinates for modal UI across the visible modeling panes.

Python only reads Blender's region rectangles and window identity. It never splits,
resizes or rearranges areas; document geometry and the layout state machine are untouched.
The existing native Window POST_PIXEL bridge paints above editor divider pixels.
"""
from dataclasses import dataclass


@dataclass(frozen=True)
class Workspace:
    x: int
    y: int
    width: int
    height: int
    type: str = "WINDOW"


def window_key():
    import bpy
    window = getattr(bpy.context, "window", None)
    return window.as_pointer() if window is not None else None


def belongs_to(key):
    return key is None or key == window_key()


def region(ui):
    """The union of visible 3D WINDOW regions, in native window pixels."""
    from . import native_popup_paint
    raw = [(r.x, r.y, r.width, r.height, r.type == "WINDOW")
           for area in ui._view3d_areas() for r in area.regions]
    bounds = native_popup_paint.workspace_bounds(raw)
    if bounds is None:
        return None
    x, y, width, height = bounds
    return Workspace(int(x), int(y), int(width), int(height))
