"""Layer colour helpers for the in-app colour popup. **No `bpy`, no rhino3dm.**

The Layers panel's colour swatch opens ``NARWHAL_OT_layer_color`` in ``ui.py``:
Blender's own colour picker inside the app, never a host program. This module keeps
only the pure colour arithmetic that popup needs.
"""
from __future__ import annotations

def to_hex(rgb):
    """``(r, g, b)`` 0..255 ints -> ``"#rrggbb"`` (lowercase).

    Raises ``ValueError`` on the wrong shape or an out-of-range component --
    a layer colour this function cannot name is refused.
    """
    try:
        seq = tuple(int(c) for c in rgb)
    except (TypeError, ValueError):
        raise ValueError(f"colour must be 3 numbers, got {rgb!r}") from None
    if len(seq) != 3 or any(c < 0 or c > 255 for c in seq):
        raise ValueError(f"colour components must be 0..255, got {rgb!r}")
    return "#%02x%02x%02x" % seq


def layer_picker_initial(rgb):
    """Return a layer-picker default with HSV Value 255, without changing ``rgb``.

    OURS: the layer-only UI preference, not a generic picker policy.
    Scale nonblack RGB uniformly to preserve hue/saturation within byte rounding;
    black starts white. Validation/coercion follows :func:`to_hex` (ValueError
    on invalid colours). Integer rounding is nearest, with halves rounded up.

    The popup starts from this value and changes the document colour only on OK --
    neither opening nor cancelling changes it.
    """
    hex_color = to_hex(rgb)
    channels = tuple(int(hex_color[i:i + 2], 16) for i in (1, 3, 5))
    peak = max(channels)
    if peak == 0:
        return (255, 255, 255)
    return tuple((2 * c * 255 + peak) // (2 * peak) for c in channels)
