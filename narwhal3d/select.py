"""the reference CAD application's object selection rules. **No `bpy`, no rhino3dm.**

The modifier action, drag direction, rectangle normalisation and click
tolerance now live in Rust (`native/ui_core/src/selection_gesture.rs`, reached
through `native_selection_gesture.py`); this module keeps the vocabulary and
`apply`, the set arithmetic the selection paths share.

Why this exists
---------------
The owner could not select anything, which blocked testing every Gumball
feature. Investigating found something worse than a bug: leaning on Blender's
own `view3d.select` gives **the wrong semantics for a the reference CAD application clone**. Measured
from `commands/selection_commands.htm`, "Select object basics":

    "Click an object to select it. Click away from the objects to deselect."
    "Drag a selection rectangle from left to right to use a window selection."
    "When you make a window selection, objects completely enclosed in the
     selection rectangle are selected."
    "Drag a selection rectangle from right to left to do a crossing selection."
    "When you make a crossing selection, all objects inside or partially inside
     the selection rectangle are selected."
    "To add objects to a selection -- Press and hold Shift while clicking single
     objects or using a window or crossing."
    "To remove objects from a selection -- Press and hold Ctrl(CMD) while
     clicking single objects or using a window or crossing."

Blender disagrees on both modifiers: Shift+click *toggles* rather than adds, and
Ctrl+click is not a remove at all. So the modifier handling cannot be delegated;
it has to be ours. What Blender's picker IS good for is the occlusion-aware hit
test ("which object is under this pixel"), which `ui` still borrows -- this module
decides what to DO with that answer.

What is deliberately NOT here
-----------------------------
The Selection Menu ("If several objects appear to be stacked in the area of the
cursor and the reference CAD application is not able to tell which one you want to select, the Selection
Menu appears"), sub-object selection, and the Selection Filters panel. Each is a
real documented feature and each needs UI we do not have; none is faked here.
"""
from __future__ import annotations

# --- what a drag direction means -------------------------------------------

#: Left-to-right drag: only objects COMPLETELY enclosed are selected.
WINDOW = "window"
#: Right-to-left drag: objects inside OR PARTIALLY inside are selected.
CROSSING = "crossing"

# --- what the modifiers mean (the reference CAD application's, not Blender's) ----------------------

#: No modifier: the new selection REPLACES whatever was selected.
REPLACE = "replace"
#: Shift: add to the selection.
ADD = "add"
#: Ctrl: remove from the selection.
REMOVE = "remove"


# --- applying a hit to a selection ----------------------------------------

def apply(current, hits, action=REPLACE):
    """The new selection, given the current one and what was just hit.

    `current` and `hits` are iterables of object names; the result is a list in a
    stable order (current order first, then new arrivals) so the caller can rely
    on it and tests can compare exactly.

    The empty-`hits` case is the documented "Click away from the objects to
    deselect": with no modifier it clears the selection. With Shift or Ctrl it
    does NOT -- clicking empty space while adding or removing asks for nothing to
    change, and wiping the selection there would make a mis-aimed Shift+click
    destroy the set the user was building.
    """
    current = list(dict.fromkeys(current or []))
    hits = list(dict.fromkeys(hits or []))

    if action == ADD:
        out = list(current)
        for name in hits:
            if name not in out:
                out.append(name)
        return out
    if action == REMOVE:
        drop = set(hits)
        return [n for n in current if n not in drop]
    # REPLACE -- including the "click away deselects everything" case
    return hits

