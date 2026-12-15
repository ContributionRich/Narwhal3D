"""Pure geometry and drag math for Narwhal 3D's Gumball transform widget.

The module has no `bpy` or rhino3dm dependency. It builds move, rotate, scale,
planar-move, origin, extrude, and menu handles in world coordinates; `ui.py`
projects those shapes and feeds pointer input back into the pure drag functions.
Unsupported modes are declared explicitly and report that they are unavailable
instead of substituting another transform.

The widget aligns to CPlane, Object, World, or View frames, keeps a constant
screen size through zoom conversion, and places its origin at the selection's
oriented bounding-box center. Appearance dimensions are centralized in :data:`SIZES_PX`
and project-specific proportions are centralized in :data:`PROPORTIONS`.
"""
from __future__ import annotations

import ctypes as _C
import math

from . import native_gumball_extrude

# --- handle kinds ----------------------------------------------------------

MOVE = "move"
ROTATE = "rotate"
SCALE = "scale"
ORIGIN = "origin"
#: Move-2D (plane) handles. the reference CAD application's name for these, from
#: the `the reference CAD application.UI.Gumball.GumballMode` enum, is `TranslateXY` / `TranslateYZ` /
#: `TranslateZX` (MEASURED -- CAD SDK.xml). We carry ONE kind plus the index
#: of the axis the plane is NORMAL to, which is the same convention `ROTATE`
#: already uses (rotate about axis i), so plane "xy" has `axis == 2`.
PLANE = "plane"

# DRAG MODES. A handle's *kind* is what was grabbed; the *mode* is
# what the drag does, which depends on the modifier keys held. the reference CAD application overloads
# every handle this way (commands/gumball.htm), so the two concepts have to be
# separate -- the same Move-2D handle is a planar move, a Scale2D or an extrude
# depending on Shift/Ctrl.
#
# These two are reached with SHIFT and are implemented:
#   Scale2D  -- "Drag with Shift to re-size the object in two axes with the same
#               scale. The Gumball origin is the base point of scaling." (on a
#               Move-2D handle)
#   Scale3D  -- "Drag with Shift to scale the object in three dimensions." (on a
#               scale handle)
SCALE_2D = "scale2d"
SCALE_3D = "scale3d"

# Reached with CTRL on handles whose Ctrl extrusion is still unimplemented
# (Rotate + Ctrl "straight loft between angles"). Named here so the widget can
# say "not implemented yet" instead of silently performing the unmodified drag
# (rule 4).
EXTRUDE = "extrude"
#: The visible spherical dot on an axis. Distinct from EXTRUDE, which is a
#: drag MODE requested by modifiers on other handles.
EXTRUDE_HANDLE = "extrude_handle"
EXTRUDE_OPEN = "extrude_open"
EXTRUDE_BOTH = "extrude_both"
CUT = "cut"

#: The MENU BALL, which the help calls the "bunny tail":
#:   "Click on the circle to show the Gumball menu."
#:   "Change the size in Gumball options. Set 0 to turn it off."
#: It was deliberately NOT drawn for several rounds, because a ball that draws and
#: does nothing when clicked would look implemented (rule 4). It is drawn now
#: because the menu it opens exists -- see MENU_ENTRIES.
MENU = "menu"

#: Which modes we can actually perform. Anything else must be reported, not done.
IMPLEMENTED_MODES = frozenset({MOVE, ROTATE, SCALE, ORIGIN, PLANE,
                               SCALE_2D, SCALE_3D, MENU})

#: The four alignments `GumballAlignment` documents (commands/gumball.htm,
#: "Gumball menu"), and whether we build each. MEASURED names; the flags are our
#: honest record of what is implemented.
#:
#: `Object` computes a deterministic right-handed orthonormal frame in
#: `native/pure_core` (`native_gumball_frame.py`) for planar curves/surfaces/faces,
#: non-planar curves (start tangent + stabilized normal/binormal), and oriented
#: solid primitives with known axis/frame recipes, while explicitly refusing
#: unsupported object types and multi-selection without a shared object frame.
ALIGNMENTS = {
    "CPlane": True,
    "Object": True,
    "World": True,
    "View": True,
}

#: the reference CAD application's default. "the reference CAD application's standard viewports come with construction planes that
#: correspond to the viewport", and the Gumball follows the CPlane unless told
#: otherwise.
DEFAULT_ALIGNMENT = "CPlane"

#: The widget's on-screen radius in pixels before zoom conversion.
DEFAULT_SIZE_PX = float(80)

#: How close (in pixels) the cursor must come to a handle to grab it. OURS --
#: the reference CAD application documents no pick tolerance for the Gumball.
PICK_TOLERANCE_PX = 11.0

# ---------------------------------------------------------------------------
# GUMBALL APPEARANCE DIMENSIONS IN PIXELS.
#
# Keys use the compatibility option names consumed by the Gumball renderer. Keeping
# every dimension in one table ensures the geometry builders scale consistently.
# ---------------------------------------------------------------------------

SIZES_PX = {
    # command option       px   profile key      help wording
    "Radius": 80,           # Radius            "size of the arcs and arrows"
    "TipLength": 20,        # TipLength         "length of the arrow heads"
    "TipWidth": 5,          # TipWidth          "width of the arrow heads"
    "TailSize": 4,          # TailSize          "size of the small rectangles"
    "PlaneLocation": 40,    # PTranDistance     "distance between a window icon and the Gumball origin"
    "PlaneSize": 20,        # PTranSize         "size of the window icons"
    "AxisThickness": 2,     # AxisThickness     "thickness of the arrow shafts"
    "ArcThickness": 2,      # ArcThickness      "thickness of the arcs"
    "MenuBallDistance": 30,  # MenuDistance     "distance between the Gumball origin and the menu circle"
    "MenuBallSize": 5,      # MenuButtonSize    "radius of the menu circle"
    "ExtrudeBallSize": 5,   # ExtrudeBallSize   "size of the extrude dots"
}

#: Plane visibility angle in degrees. Zero shows a plane only face-on; ninety
#: always shows it. Kept separate from :data:`SIZES_PX` because it is not a length.
PLANE_VISIBILITY_ANGLE_DEG = 50.0

#: Line widths, in pixels, straight from :data:`SIZES_PX`. Absolute pixel values in
#: the reference CAD application, so they are NOT scaled by the widget size.
AXIS_THICKNESS_PX = float(SIZES_PX["AxisThickness"])
ARC_THICKNESS_PX = float(SIZES_PX["ArcThickness"])


def _frac(key):
    """One of :data:`SIZES_PX` as a fraction of the widget `Radius`.

    the reference CAD application stores each size as an INDEPENDENT pixel count; we store the widget size
    once and everything else as a fraction of it, so our single `size` argument
    still scales the whole widget. At the default Radius the two models agree
    exactly, which is the case that matters -- they differ only if a user changes
    Radius alone, and we have no UI for that yet.
    """
    return SIZES_PX[key] / float(SIZES_PX["Radius"])


#: Widget proportions as fractions of the widget size.
#:
#: Seven are now **MEASURED** (see :data:`SIZES_PX`), two are DERIVED from one
#: measured sentence, and the rest are flagged OURS individually -- the help
#: describes those handles' behaviour but never their geometry, and the binary has
#: no setting for them.
PROPORTIONS = {
    # The arrows run to the full radius. the reference CAD application's single `Radius` setting covers
    # "the size of the arcs and arrows", so in the reference CAD application the arcs run to 1.0 as well --
    # see `arc_radius` below for why ours do not.
    "arrow_tip": 1.0,
    # OURS, AND A DELIBERATE DEVIATION FROM THE REFERENCE CAD APPLICATION. the reference CAD application's `Radius` governs the
    # arcs and the arrows together, and McNeel's widget drawing measures the arcs at
    # the full radius, so faithful would be 1.0 -- which is what this was.
    #
    # At 1.0 the arc ends at the arrow tip, so the whole arrow falls within
    # PICK_TOLERANCE_PX of an arc and the rotate handle can win an intended move click.
    #
    # 0.85 leaves 12 px of arrow beyond the arc at the default size -- just over the
    # 11 px tolerance, so the arrow's last stretch is unambiguously the arrow.
    # Recorded rather than silently tuned: set this back to 1.0 to match the reference CAD application
    # exactly and accept the ambiguity.
    "arc_radius": 0.85,
    "head_len": _frac("TipLength"),     # MEASURED: TipLength = 20 px
    # MEASURED value, DERIVED reading: `TipWidth` = 5 and ours is a HALF-width.
    # McNeel's widget drawing settles which: the red arrowhead there is ~12 px
    # across at a scale where the arcs are 80, i.e. ~5 either side of the shaft,
    # so the reference CAD application's 5 is the half-width and not the full width.
    "head_half": _frac("TipWidth"),
    # Same shape of reading: `TailSize` = 4 is the HALF-size of the little scale
    # square (the drawing's squares measure ~8 px across at that scale).
    "scale_half": _frac("TailSize"),
    "plane_at": _frac("PlaneLocation"),     # MEASURED: PTranDistance = 40 px
    "plane_size": _frac("PlaneSize"),       # MEASURED: PTranSize = 20 px
    "menu_at": _frac("MenuBallDistance"),   # MEASURED: MenuDistance = 30 px
    "menu_radius": _frac("MenuBallSize"),   # MEASURED: MenuButtonSize = 5 px
    "extrude_radius": _frac("ExtrudeBallSize"),  # MEASURED: 5 px
    # --- still OURS: no the reference CAD application setting and no measurement exists for these ---
    # Where along the axis the scale square sits. the reference CAD application has no appearance setting
    # for it (its `X/Y/Z scale handle length` strings are per-object, written by
    # SetScaleHandles, not a default). Both McNeel images put the scale squares
    # BEYOND the arcs at the end of a dotted line, so this is > arc_radius.
    "scale_at": 1.15,
    # Where the extrude dot sits on each move axis. the reference CAD application exposes its SIZE but not its
    # location; 0.62 is OURS, inside the cone and clear of the origin/rotation arc.
    "extrude_at": 0.62,
    "arc_span": 90.0,        # rotate arc sweep, in degrees. OURS.
    "arc_segments": 16,      # OURS: tessellation, not appearance
    "origin_half": 0.045,    # half-width of the origin marker. OURS.
    "menu_segments": 12,     # OURS: tessellation, not appearance
    # Dash length of the LEADER lines, as a fraction of the widget size. the reference CAD application's
    # help says the Scale and Menu handles each include a "dotted line connecting
    # to the Gumball origin" (MEASURED, see `_dashed_segment`), but never how long
    # the dashes are. OURS. Gap is the same length as the dash.
    "leader_dash": 0.05,
}

#: Which side of its axis the Scale handle sits on, as a multiplier.
#:
#: Scale handles sit opposite move arrows at the end of dotted leaders. Placing the
#: square on the arrow side would overlap both the rotate arc and arrow shaft. Read by BOTH
#: :func:`_scale_handle` (where the square is drawn) and `ui`'s drag setup (which
#: needs the same direction to get the sign of the scale right) -- via
#: :func:`scale_axis_direction`, so there is one definition and not two that can
#: drift apart.
SCALE_HANDLE_SIGN = -1.0


def scale_axis_direction(axis_dir):
    """The direction, from the widget origin, in which the Scale handle lies.

    The single source of truth for :data:`SCALE_HANDLE_SIGN`. A scale drag measures
    the cursor's travel along the handle's own direction, so if this and
    :func:`_scale_handle` disagreed, dragging the square outward would SHRINK the
    object. Keeping this as the single source of truth prevents those paths from diverging.
    """
    return _mul(axis_dir, SCALE_HANDLE_SIGN)

#: Axis colours and the origin/menu colour live in Rust (`ui_gumball_widget.rs`).

#: Colour of the handle under the cursor / being dragged. OURS.
HIGHLIGHT_COLOR = (1.0, 0.85, 0.1, 1.0)

_EPS = 1e-9


# ---------------------------------------------------------------------------
# tiny vector helpers (kept local so this module stays dependency-free, the
# same reason preview.py has its own)
# ---------------------------------------------------------------------------

def _sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _mul(v, s):
    return (v[0] * s, v[1] * s, v[2] * s)


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _cross(a, b):
    return (a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0])


def _length(v):
    return math.sqrt(_dot(v, v))


def _unit(v):
    n = _length(v)
    if n < _EPS:
        return None
    return (v[0] / n, v[1] / n, v[2] / n)


# ---------------------------------------------------------------------------
# where the widget sits
# ---------------------------------------------------------------------------

def plane_axes(plane):
    """The widget's three axes: the CPlane's x, y and normal, in that order.

    the reference CAD application: "Gumball widgets align to the construction plane xyz directions."
    """
    return (plane.xaxis, plane.yaxis, plane.zaxis)


def _rotate_vec(v, axis, angle):
    """`v` rotated by `angle` radians about the unit `axis` (Rodrigues)."""
    c, s = math.cos(angle), math.sin(angle)
    k = axis
    kxv = _cross(k, v)
    kdv = _dot(k, v)
    return tuple(v[i] * c + kxv[i] * s + k[i] * kdv * (1.0 - c) for i in range(3))


def rotate_frame(plane, axis_dir, angle):
    """`plane` with its x and y axes turned `angle` radians about `axis_dir` (origin
    kept). When auto-reset is off, this is the frame retained after a rotate drag.
    Returns a plane of the same type, or `plane` for no turn."""
    n = _unit(axis_dir)
    if n is None or abs(angle) < 1e-15:
        return plane
    x = _rotate_vec(tuple(plane.xaxis), n, angle)
    y = _rotate_vec(tuple(plane.yaxis), n, angle)
    return type(plane)(plane.origin, x, y)


#: AutoReset is off by default, so a rotated widget keeps its turned orientation.
DEFAULT_AUTORESET = False

#: OURS: neither the command page nor the Gumball options page gives a default for
#: "Rotate View Around Gumball"; off by default so orbit matches the usual view centre
#: until the user opts in.
DEFAULT_ROTATE_VIEW_AROUND = False

# ---------------------------------------------------------------------------
# the widget's drawable geometry
# ---------------------------------------------------------------------------

class Handle:
    """One grabbable part of the widget.

    `polylines` is what to DRAW (world points). `hot` is what to HIT-TEST against
    -- usually the same, but the arrowhead is not worth hit-testing separately and
    a square handle is easier to grab as its centre cross. Keeping them apart
    means a handle can be drawn ornately and still picked simply.
    """

    __slots__ = ("kind", "axis", "polylines", "hot", "color", "label", "solids")

    def __init__(self, kind, axis, polylines, hot, color, label, solids=None):
        self.kind = kind
        self.axis = axis
        self.polylines = polylines
        self.hot = hot
        self.color = color
        self.label = label
        #: FILLED 3-D parts as ``(p0, p1, p2, outward_normal)`` triangles: the arrow's
        #: cone tip plus the scale and origin cubes. The drawing side
        #: culls back faces and shades by the normal, so they read as solids.
        self.solids = list(solids or [])

    @property
    def key(self):
        """A stable identity for "the same handle", independent of rebuilds."""
        return (self.kind, self.axis)

    def __repr__(self):  # pragma: no cover - debugging aid
        return f"Handle({self.kind}, axis={self.axis})"


def plane_delta(normal, start_world, cursor_world):
    """The translation of a Move-2D drag: motion with the normal component removed.

    "Drag a Move 2D handle to constrain movement on the plane"
    (commands/gumball.htm). The cursor moves in space; the object must move only
    within the plane, so the component along the plane normal is projected out.
    Returns a world (dx, dy, dz).
    """
    d = _sub(cursor_world, start_world)
    n = _unit(normal) if normal else None
    if n is None:
        return d
    along = _dot(d, n)
    return (d[0] - n[0] * along, d[1] - n[1] * along, d[2] - n[2] * along)


def drag_mode(kind, shift=False, ctrl=False):
    """What a drag on handle `kind` DOES, given the modifiers held.

    Routed deterministically through Rust (`native_gumball_extrude.drag_mode`):

    =============  ==========  ====================  =====================
    handle         plain       Shift                 Ctrl
    =============  ==========  ====================  =====================
    move arrow     move axis   (none documented)     Extrude "closed extrude"
    Move-2D plane  move plane  **Scale2D**           Extrude, on the plane
    scale handle   Scale1D     **Scale3D**           Extrude "inwards or outwards"
    rotate arc     rotate      (none documented)     straight loft between angles
    origin         free move   (none documented)     (none documented)
    =============  ==========  ====================  =====================

    OURS: Ctrl on Move-2D (`PLANE`) maps to :data:`EXTRUDE_PLANE` and Ctrl on
    a scale handle (`SCALE`) maps to :data:`EXTRUDE_SCALE`; both are implemented.
    Ctrl on `ROTATE` ("straight loft between angles") remains :data:`EXTRUDE`
    and is explicitly refused by name.

    Shift on a handle with no documented Shift behaviour returns the plain mode:
    the reference CAD application does not invent an action there, so neither do we.
    """
    mode, _implemented = native_gumball_extrude.drag_mode(
        kind, shift=bool(shift), ctrl=bool(ctrl)
    )
    return mode


#: Ctrl-drag on a move arrow (or plain Extrude dot) extrudes along that axis.
EXTRUDE_AXIS = "extrude_axis"
#: OURS: Ctrl-drag on a Move-2D plane handle constrains extrusion on that plane
#: along the in-plane drag vector (`plane_delta`).
EXTRUDE_PLANE = "extrude_plane"
#: OURS: Ctrl-drag on a scale handle measures drag along the selected planar
#: face's outward normal and extrudes it inward/outward via exact push/pull.
EXTRUDE_SCALE = "extrude_scale"
#: All implemented Gumball extrude drag modes.
EXTRUDE_MODES = frozenset({EXTRUDE_AXIS, EXTRUDE_PLANE, EXTRUDE_SCALE, EXTRUDE_OPEN})


def mode_is_implemented(mode):
    """True if :func:`drag_mode` returned something we can actually perform."""
    return mode in IMPLEMENTED_MODES or mode in EXTRUDE_MODES


def mode_not_implemented_message(mode, kind=None):
    """Explain an unavailable Narwhal Gumball mode without substituting behavior."""
    if mode == EXTRUDE_BOTH:
        return "Gumball: Shift-drag Both Sides from the dot is not implemented yet"
    if mode == EXTRUDE:
        if kind == ROTATE:
            return "Gumball: Ctrl-drag Rotate (straight loft between angles) is not implemented yet"
        return "Gumball: Ctrl-drag Extrude is not implemented yet"
    if mode == CUT:
        return "Gumball: the Cut handle is not implemented yet"
    return f"Gumball: the {mode} mode is not implemented yet"


# ---------------------------------------------------------------------------
# numeric entry: click a handle, then type a value
#
# commands/gumball.htm, "Common operations": "Numeric input -- Click on any
# handle. Type a number for distance, rotation angle, or scale factor." And per
# handle, explicitly:
#   move handle   -- "Click on the move handle to type the moving distance."
#   rotate handle -- "Click on the rotate handle to type the rotation angle."
#   scale handle  -- "Click on a scale handle to type a scale factor."
#   Move-2D       -- "Shift + click on the Move 2D handle to type a scale factor."
# ---------------------------------------------------------------------------

NUMERIC_DISTANCE = "distance"
NUMERIC_ANGLE = "angle"
NUMERIC_FACTOR = "factor"


def numeric_kind(mode):
    """What a typed number MEANS for `mode`, or None if the reference CAD application documents none.

    `None` is a real answer, not a gap to paper over. A plain click on a Move-2D
    handle is the case that matters: the reference CAD application documents Shift+click there (a scale
    factor) but **not** an unmodified click, and a planar move has no single
    direction a lone number could describe. Inventing one would put geometry
    somewhere the user did not ask for, so the caller must refuse instead.
    """
    if mode == MOVE:
        return NUMERIC_DISTANCE
    if mode == ROTATE:
        return NUMERIC_ANGLE
    if mode in (SCALE, SCALE_2D):
        return NUMERIC_FACTOR
    if mode == SCALE_3D:
        # DERIVED, not quoted: the per-handle line covers a plain click on a
        # scale handle, and the "Common operations" line says "any handle", so a
        # Shift+click (Scale3D) taking a factor follows. Flagged because it is an
        # inference from two sentences rather than one statement.
        return NUMERIC_FACTOR
    return None


#: Prompt wording. **OURS** -- the help says a number is typed but never shows
#: the prompt, so these are our phrasing in the reference CAD application's style, not measured strings.
NUMERIC_PROMPTS = {
    NUMERIC_DISTANCE: "Distance",
    NUMERIC_ANGLE: "Angle (deg)",
    NUMERIC_FACTOR: "Scale factor",
}


def numeric_prompt(mode, axis=None):
    """The command-line prompt for a numeric-entry click, or None.

    Includes which handle was clicked, because with four viewports and three axes
    the widget alone does not make that obvious.
    """
    kind = numeric_kind(mode)
    if kind is None:
        return None
    base = NUMERIC_PROMPTS[kind]
    if mode in (PLANE, SCALE_2D) and isinstance(axis, int):
        where = "".join("xyz"[i] for i in sorted(((axis + 1) % 3,
                                                  (axis + 2) % 3)))
    elif isinstance(axis, int):
        where = "xyz"[axis]
    else:
        where = None
    return f"{base} ({where}):" if where else f"{base}:"


def numeric_not_available_message(mode):
    """Explain why a clicked handle cannot take a typed number."""
    if mode == PLANE:
        return ("Gumball: a Move-2D handle takes a typed scale factor only with "
                "Shift -- Shift+click it instead")
    if mode == ORIGIN:
        return "Gumball: the origin handle does not take a typed value"
    return f"Gumball: the {mode} handle does not take a typed value"


# ---------------------------------------------------------------------------
# alignment: which frame the widget's axes follow (GumballAlignment)
#
# commands/gumball.htm, "Gumball menu", quoted:
#   Align to CPlane -- "Gumball widgets align to the construction plane xyz
#       directions. The Gumball origin will be at the CPlane oriented bounding box
#       center of the object."
#   Align to World  -- "Gumball widgets align to world xyz directions. The Gumball
#       origin will be at the World oriented bounding box center of the object."
#   Align to View   -- "Gumball widgets align to the view plane of the current
#       viewport."
#   Align to Object -- "Gumball widgets align to the object. The default alignment
#       is different for different object types."
#       OURS: per-object frames are computed in `native/pure_core` (`gumball_frame.rs`)
#       for planar curves/surfaces/faces, non-planar curves (start tangent + stabilized
#       normal/binormal), Picture frames, and primitive solid recipes; unsupported
#       object types and multi-selection refuse explicitly with no silent fallback.
#
# Note the second sentence of CPlane and World: the alignment decides the frame
# the BOUNDING BOX is measured in as well as the axis directions. `ui._oriented_gumball_center`
# already takes a frame, so returning the frame here is enough to get both.
# ---------------------------------------------------------------------------

def canonical_alignment(name):
    """Map any casing of an alignment name to its declared spelling, or None.

    Needed because the command line is case-insensitive but the declared keys are
    not plain capitalised words: ``str.capitalize()`` turns "CPlane" into
    "Cplane" and the lookup then misses. A dedicated fold avoids that whole class
    of bug -- and it bit immediately when this was written with `.capitalize()`.
    """
    key = str(name or "").strip().lower()
    for declared in ALIGNMENTS:
        if declared.lower() == key:
            return declared
    return None


def frame_for_alignment(name, cplane_frame=None, world_frame=None,
                        view_frame=None, object_frame=None):
    """The frame the widget should use, or None if we cannot build it.

    The candidate frames are passed IN rather than looked up: this module is
    deliberately dependency-free (no `cplane`, no `bpy`, no rhino3dm), and the
    caller already knows all four. Any object with `origin`/`xaxis`/`yaxis` works.

    Returns None for an alignment we do not implement, or when the caller could
    not supply the frame it needs -- the caller then reports rather than silently
    falling back, because a Gumball quietly using the wrong frame is exactly the
    sort of thing nobody notices until geometry lands in the wrong place.
    """
    key = canonical_alignment(name)
    if key == "CPlane":
        return cplane_frame
    if key == "Object":
        return object_frame
    if key == "World":
        return world_frame          # "world xyz directions"
    if key == "View":
        return view_frame
    return None                     # an unknown name


def alignment_is_implemented(name):
    """True if `name` is an alignment we can actually honour."""
    key = canonical_alignment(name)
    return bool(key and ALIGNMENTS.get(key, False))


def alignment_not_implemented_message(name, reason=None):
    """Explain an unavailable alignment without silently using another frame."""
    if canonical_alignment(name) == "Object":
        if reason:
            return f"Gumball: Align to Object is not implemented yet for {reason}"
        return ("Gumball: Align to Object is not implemented yet because the "
                "per-object frame is unavailable")
    return f"Gumball: the {name} alignment is not implemented yet"


# ---------------------------------------------------------------------------
# widget geometry, shading and picking: Rust (`native/ui_core/src/ui_gumball_widget.rs`)
#
# Python keeps only this ctypes call and the `Handle` records `ui` draws from. A
# missing or mismatched library raises `GumballNativeError` by name; there is no
# Python twin to fall back to (retired at gate 32, A4 #1).
# ---------------------------------------------------------------------------

_KINDS = (MOVE, ROTATE, SCALE, ORIGIN, PLANE, EXTRUDE_HANDLE, MENU)
_KIND_CODES = {kind: code for code, kind in enumerate(_KINDS)}
_PROPORTION_FIELDS = (
    "arrow_tip", "arc_radius", "head_len", "head_half", "scale_half", "plane_at",
    "plane_size", "menu_at", "menu_radius", "extrude_radius", "scale_at", "extrude_at",
    "arc_span", "arc_segments", "origin_half", "menu_segments", "leader_dash")


class GumballNativeError(RuntimeError):
    """Native Gumball widget support is missing, incompatible or rejected the input."""


class _Proportions(_C.Structure):
    _fields_ = [(name, _C.c_double) for name in _PROPORTION_FIELDS]


class _BuildInput(_C.Structure):
    _fields_ = [("origin", _C.c_double * 3), ("axes", _C.c_double * 9),
                ("size", _C.c_double), ("view_dir", _C.c_double * 3),
                ("has_view_dir", _C.c_uint32), ("extrude", _C.c_uint32),
                ("plane_angle_deg", _C.c_double), ("proportions", _Proportions)]


class _HandleRec(_C.Structure):
    _fields_ = [("kind", _C.c_uint32), ("axis", _C.c_int32), ("color", _C.c_double * 4),
                ("label", _C.c_char * 16), ("label_len", _C.c_uint32),
                ("draw_first", _C.c_uint32), ("draw_count", _C.c_uint32),
                ("hot_first", _C.c_uint32), ("hot_count", _C.c_uint32),
                ("solid_first", _C.c_uint32), ("solid_count", _C.c_uint32),
                ("reserved", _C.c_uint32)]


class _Counts(_C.Structure):
    _fields_ = [("handles", _C.c_uint64), ("polylines", _C.c_uint64),
                ("points", _C.c_uint64), ("solids", _C.c_uint64)]


class _BuildOutput(_C.Structure):
    _fields_ = [("handles", _C.POINTER(_HandleRec)), ("handle_capacity", _C.c_uint64),
                ("polyline_ends", _C.POINTER(_C.c_uint32)), ("polyline_capacity", _C.c_uint64),
                ("points", _C.POINTER(_C.c_double)), ("point_capacity", _C.c_uint64),
                ("solids", _C.POINTER(_C.c_double)), ("solid_capacity", _C.c_uint64)]


class _ShadeView(_C.Structure):
    _fields_ = [("perspective", _C.c_uint32), ("has_view_dir", _C.c_uint32),
                ("eye", _C.c_double * 3), ("view_dir", _C.c_double * 3),
                ("shade_min", _C.c_double)]


_bound = None


def _library():
    global _bound
    try:
        from . import native_textfield
        lib = native_textfield.library()
        if _bound is lib:
            return lib
        lib.narwhal_ui_gumball_widget_abi.restype = _C.c_uint32
        if lib.narwhal_ui_gumball_widget_abi() != 1:
            raise GumballNativeError("narwhal_ui_gumball_widget_abi mismatch")
        lib.narwhal_ui_gumball_build.argtypes = [
            _C.POINTER(_BuildInput), _C.POINTER(_BuildOutput), _C.POINTER(_Counts)]
        lib.narwhal_ui_gumball_build.restype = _C.c_uint32
        lib.narwhal_ui_gumball_pick.argtypes = [
            _C.POINTER(_C.c_uint32), _C.POINTER(_C.c_double), _C.c_uint64] + [_C.c_double] * 5 + [
            _C.POINTER(_C.c_int64)]
        lib.narwhal_ui_gumball_pick.restype = _C.c_uint32
        lib.narwhal_ui_gumball_shade.argtypes = [
            _C.POINTER(_C.c_double), _C.POINTER(_C.c_double), _C.c_uint64,
            _C.POINTER(_ShadeView), _C.POINTER(_C.c_double), _C.POINTER(_C.c_double),
            _C.POINTER(_C.c_uint64)]
        lib.narwhal_ui_gumball_shade.restype = _C.c_uint32
    except GumballNativeError:
        raise
    except Exception as exc:  # noqa: BLE001 -- refused by name below
        raise GumballNativeError(f"native Gumball widget unavailable: {exc}") from exc
    _bound = lib
    return lib


def _v3(v):
    return (float(v[0]), float(v[1]), float(v[2]))


def build(origin, plane, size, view_dir=None, proportions=None,
          plane_angle_deg=PLANE_VISIBILITY_ANGLE_DEG, extrude=False):
    """Every handle of the widget, in world coordinates and pick-priority order.

    `size` is the widget length in WORLD units; `view_dir` decides which axes are
    hidden end-on, which rotate arcs are edge-on and which Move-2D handles show
    (none without it). `proportions` overrides :data:`PROPORTIONS`; a zero size
    turns a handle family off. [] for a missing frame or non-positive size.
    """
    if origin is None or plane is None or size is None or size <= 0:
        return []
    p = dict(PROPORTIONS)
    if proportions:
        p.update(proportions)
    lib = _library()
    axes = [c for axis in plane_axes(plane) for c in _v3(axis)]
    data = _BuildInput(origin=(_C.c_double * 3)(*_v3(origin)), axes=(_C.c_double * 9)(*axes),
                       size=float(size), plane_angle_deg=float(plane_angle_deg),
                       extrude=1 if extrude else 0,
                       proportions=_Proportions(*(float(p[f]) for f in _PROPORTION_FIELDS)))
    if view_dir is not None:
        data.view_dir = (_C.c_double * 3)(*_v3(view_dir))
        data.has_view_dir = 1
    counts = _Counts()
    out = _BuildOutput()
    status = lib.narwhal_ui_gumball_build(data, out, counts)
    if status == 3:
        recs = (_HandleRec * counts.handles)()
        ends = (_C.c_uint32 * counts.polylines)()
        points = (_C.c_double * (3 * counts.points))()
        solids = (_C.c_double * (12 * counts.solids))()
        out = _BuildOutput(recs, counts.handles, ends, counts.polylines,
                           points, counts.points, solids, counts.solids)
        status = lib.narwhal_ui_gumball_build(data, out, counts)
    elif status == 0:
        recs = ends = points = solids = ()
    if status != 0:
        raise GumballNativeError(f"narwhal_ui_gumball_build refused the widget (status={status})")

    def lines(first, count):
        res = []
        for i in range(first, first + count):
            lo = ends[i - 1] if i else 0
            res.append([tuple(points[3 * k:3 * k + 3]) for k in range(lo, ends[i])])
        return res

    handles = []
    for rec in recs:
        solid = []
        for s in range(rec.solid_first, rec.solid_first + rec.solid_count):
            q = solids[12 * s:12 * s + 12]
            solid.append((tuple(q[0:3]), tuple(q[3:6]), tuple(q[6:9]), tuple(q[9:12])))
        handles.append(Handle(
            _KINDS[rec.kind], None if rec.axis < 0 else rec.axis,
            lines(rec.draw_first, rec.draw_count), lines(rec.hot_first, rec.hot_count),
            tuple(rec.color), rec.label[:rec.label_len].decode(), solids=solid))
    return handles


#: How many distinct widgets :func:`build_cached` remembers (one per pane is typical).
_BUILD_CACHE_SIZE = 8
_build_cache = {}


def build_cached(origin, plane, size, view_dir=None, extrude=False):
    """:func:`build`, returning the SAME handle list while its inputs are unchanged.

    The widget is rebuilt on every hover and press but only changes with the frame,
    zoom, view or proportions, so the key is every input `build` reads. Handles are
    never mutated, so sharing them is safe, and the stable identity lets `ui` reuse
    its packed hit-test arrays.
    """
    try:
        key = (tuple(map(float, origin)),
               tuple(tuple(map(float, axis)) for axis in plane_axes(plane)),
               float(size), None if view_dir is None else tuple(map(float, view_dir)),
               bool(extrude), tuple(PROPORTIONS.items()))
        hash(key)
    except (TypeError, ValueError, AttributeError):
        return build(origin, plane, size, view_dir=view_dir, extrude=extrude)
    handles = _build_cache.pop(key, None)
    if handles is None:
        # MEASURED (a live grip drag): the widget follows the dragged grip, so its
        # ORIGIN moves on every mouse event and every pane rebuilt it (~19 ms of a
        # ~55 ms event). Everything else `build` reads is unchanged, and the widget is
        # its shape around the origin moved by the origin: built once at the world
        # origin and translated here. Display and hit-test only.
        shape_key = key[1:]
        shape = _shape_cache.pop(shape_key, None)
        if shape is None:
            shape = build((0.0, 0.0, 0.0), plane, size, view_dir=view_dir, extrude=extrude)
            while len(_shape_cache) >= _BUILD_CACHE_SIZE:
                _shape_cache.pop(next(iter(_shape_cache)))
        _shape_cache[shape_key] = shape
        handles = _translated(shape, key[0])
        while len(_build_cache) >= _BUILD_CACHE_SIZE:
            _build_cache.pop(next(iter(_build_cache)))
    _build_cache[key] = handles
    return handles


#: `build_cached`'s widgets built at the world origin, keyed without the origin.
_shape_cache = {}


def _translated(handles, origin):
    """Copies of `handles` moved by `origin` (points only; normals are directions)."""
    ox, oy, oz = origin

    def mv(p):
        return None if p is None else (p[0] + ox, p[1] + oy, p[2] + oz)

    out = []
    for h in handles:
        out.append(Handle(h.kind, h.axis,
                          [[mv(p) for p in pl] for pl in h.polylines],
                          [[mv(p) for p in pl] for pl in h.hot], h.color, h.label,
                          [(mv(t[0]), mv(t[1]), mv(t[2])) + tuple(t[3:]) for t in h.solids]))
    return out


#: Pick tolerance margin for the MENU BALL, in pixels: it is picked against its own
#: radius plus this (never more than :data:`PICK_TOLERANCE_PX`), so it cannot swallow
#: clicks meant for the arrows. OURS.
MENU_PICK_MARGIN_PX = 2.0


def pick_scored(scored, tolerance=PICK_TOLERANCE_PX, size_px=None):
    """The handle the cursor grabs from ``(handle, distance_px)`` pairs in build order.

    Rust holds each handle to its own tolerance (the menu ball to its radius plus
    :data:`MENU_PICK_MARGIN_PX`) and breaks exact ties toward the earlier handle.
    """
    scored = list(scored)
    n = len(scored)
    kinds = (_C.c_uint32 * n)(*(_KIND_CODES[h.kind] for h, _d in scored))
    dists = (_C.c_double * n)(*(float(d) for _h, d in scored))
    index = _C.c_int64(-1)
    size = DEFAULT_SIZE_PX if size_px is None else float(size_px)
    status = _library().narwhal_ui_gumball_pick(
        kinds, dists, n, float(tolerance), size, float(PROPORTIONS["menu_radius"]),
        float(MENU_PICK_MARGIN_PX), float(PICK_TOLERANCE_PX), _C.byref(index))
    if status != 0 or not -1 <= index.value < n:
        raise GumballNativeError(f"narwhal_ui_gumball_pick refused (status={status})")
    return None if index.value < 0 else scored[index.value][0]


def shade_solids(handles, perspective, eye, view_dir, active=None, shade_min=0.55,
                 highlight=None):
    """``(positions, colours)`` for the handles' filled parts, front faces only.

    Each front face is shaded by how squarely it faces the viewer (perspective: the
    eye-to-centroid ray; orthographic: `view_dir`, or -Z without one).
    """
    tris, cols = [], []
    for h in handles:
        base = (highlight if highlight is not None else HIGHLIGHT_COLOR) if h.key == active else h.color
        for tri in h.solids:
            tris.extend(c for v in tri for c in v)
            cols.extend(base)
    n = len(tris) // 12
    if not n:
        return [], []
    view = _ShadeView(perspective=1 if perspective else 0, eye=(_C.c_double * 3)(*_v3(eye)),
                      shade_min=float(shade_min))
    if view_dir is not None:
        view.view_dir = (_C.c_double * 3)(*_v3(view_dir))
        view.has_view_dir = 1
    pos = (_C.c_double * (9 * n))()
    col = (_C.c_double * (4 * n))()
    count = _C.c_uint64()
    status = _library().narwhal_ui_gumball_shade(
        (_C.c_double * (12 * n))(*tris), (_C.c_double * (4 * n))(*cols), n, view,
        pos, col, _C.byref(count))
    if status != 0 or count.value > n:
        raise GumballNativeError(f"narwhal_ui_gumball_shade refused (status={status})")
    m = count.value
    positions = [tuple(pos[3 * k:3 * k + 3]) for k in range(3 * m)]
    colours = [tuple(col[4 * t:4 * t + 4]) for t in range(m) for _ in range(3)]
    return positions, colours

# ---------------------------------------------------------------------------
# drag math -- one function per handle kind
# ---------------------------------------------------------------------------

def move_distance(axis_start_2d, axis_end_2d, axis_world_length,
                  mouse_start, mouse_now):
    """How far along its axis a Move/Scale drag has travelled, in world units.

    Measured in SCREEN space on purpose. Resolving the cursor onto the CPlane (the
    way a point pick does) cannot move anything along the CPlane **normal** -- the
    z arrow would be dead in every axis-aligned pane. Projecting the mouse travel onto the axis *as drawn* works
    for all three axes, in parallel and perspective panes alike:

        world = (mouse_travel . axis_screen_unit) * world_length / screen_length

    Returns 0.0 when the axis projects to (nearly) nothing -- i.e. you are looking
    straight down it, where a drag has no unambiguous direction.
    """
    if None in (axis_start_2d, axis_end_2d, mouse_start, mouse_now):
        return 0.0
    sx = axis_end_2d[0] - axis_start_2d[0]
    sy = axis_end_2d[1] - axis_start_2d[1]
    screen_len = math.hypot(sx, sy)
    if screen_len < 1e-6 or axis_world_length is None or axis_world_length <= 0:
        return 0.0
    ux, uy = sx / screen_len, sy / screen_len
    travel = ((mouse_now[0] - mouse_start[0]) * ux
              + (mouse_now[1] - mouse_start[1]) * uy)
    return travel * axis_world_length / screen_len


def translation(axis_dir, distance):
    """The world delta for moving `distance` along `axis_dir`."""
    u = _unit(axis_dir)
    if u is None:
        return (0.0, 0.0, 0.0)
    return _mul(u, distance)


def snapped_origin_delta(widget_origin, snap_point):
    """The translation that puts the widget ORIGIN exactly on a snap.

    Snappy dragging moves the widget center to the snap point. Adding cursor-to-snap
    motion instead would leave the center offset by the initial mouse-down distance.
    """
    if widget_origin is None or snap_point is None:
        return (0.0, 0.0, 0.0)
    return _sub(snap_point, widget_origin)


def free_translation(start_world, cursor_world):
    """The world delta for an ORIGIN-handle drag.

    the reference CAD application: "Drag the Gumball origin point to move the whole object in any
    direction." Both points come from the pane's CPlane pick, so the motion is
    free *within that plane* -- which is what "any direction" means for a cursor
    that lives on the construction plane.
    """
    if start_world is None or cursor_world is None:
        return (0.0, 0.0, 0.0)
    return _sub(cursor_world, start_world)


def rotate_angle(origin, axis_dir, start_world, cursor_world):
    """The signed angle (radians) a Rotate drag has swept about `axis_dir`.

    Both world points are intersections of the mouse ray with the **rotation
    plane** (the plane through `origin` whose normal is the axis), so the angle is
    exact rather than a screen-space approximation. The sign follows the
    right-hand rule about the axis, so dragging the arc the way it is drawn gives
    a positive angle.

    Returns 0.0 if either point coincides with the origin (no defined angle).
    """
    n = _unit(axis_dir)
    if n is None or origin is None or start_world is None or cursor_world is None:
        return 0.0
    a = _sub(start_world, origin)
    b = _sub(cursor_world, origin)
    # drop any component along the axis: only motion IN the rotation plane counts
    a = _sub(a, _mul(n, _dot(a, n)))
    b = _sub(b, _mul(n, _dot(b, n)))
    la, lb = _length(a), _length(b)
    if la < _EPS or lb < _EPS:
        return 0.0
    cos_t = max(-1.0, min(1.0, _dot(a, b) / (la * lb)))
    angle = math.acos(cos_t)
    if _dot(_cross(a, b), n) < 0.0:
        angle = -angle
    return angle


def scale_factor(origin, axis_dir, start_world, cursor_world, minimum=1e-4):
    """The Scale1D factor for a drag, about the gumball origin.

    the reference CAD application: "Drag a scale handle to scale in one dimension along the arrow. The
    Gumball origin is the base point of scaling." So the factor is the ratio of
    the cursor's distance along the axis to where the drag started:

        factor = (cursor . axis) / (start . axis)

    Clamped at `minimum` and never negative: dragging past the origin in the reference CAD application
    flattens the object rather than mirroring it ("The object will be made flat
    in the scaling direction"). Returns 1.0 (no change) when the start had no
    extent along the axis, because there is no ratio to take.
    """
    n = _unit(axis_dir)
    if n is None or origin is None or start_world is None or cursor_world is None:
        return 1.0
    d0 = _dot(_sub(start_world, origin), n)
    d1 = _dot(_sub(cursor_world, origin), n)
    if abs(d0) < _EPS:
        return 1.0
    f = d1 / d0
    return max(minimum, f)


def scale_from_distance(start_distance, travelled, minimum=1e-4):
    """Scale1D factor from an axis distance and how far the drag moved along it.

    The screen-space sibling of :func:`scale_factor`, for the same reason
    :func:`move_distance` is screen-space: a scale handle on the CPlane normal
    cannot be dragged by a cursor pinned to the CPlane. `start_distance` is where
    the handle sat along the axis (world units from the origin).
    """
    if start_distance is None or abs(start_distance) < _EPS:
        return 1.0
    return max(minimum, (start_distance + travelled) / start_distance)


# ---------------------------------------------------------------------------
# what a drag reports on the command line
# ---------------------------------------------------------------------------

# ---------------------------------------------------------------------------
# COPY WHILE DRAGGING  (commands/gumball.htm)
#
#   "Copy - Tap Alt -- While dragging, tap Alt to make a copy of the object.
#    Tap Alt again to leave copy mode."
#
# It is a TOGGLE held for the duration of one drag, not a modifier you hold: the
# help says "tap", and says tapping again leaves the mode.  The same wording
# appears under the Move handle, the Move 2D handle and the Extrude handle.
# ---------------------------------------------------------------------------

#: Handle kinds whose drag is a pure TRANSLATION, so leaving a copy behind is just
#: the negative of what has been applied so far. Copy on a rotate or a scale would
#: need the inverse of that transform instead, which is a different job -- so those
#: report rather than doing something approximate.
COPYABLE_KINDS = frozenset({MOVE, PLANE, ORIGIN})


def copy_is_available(kind):
    """Whether Alt-tap copy works for a drag of `kind`."""
    return kind in COPYABLE_KINDS


def copy_not_available_message(kind):
    """Why Alt-tap copy is refused for `kind`. Rule 4: say it, do not approximate."""
    return (f"Gumball: copy while dragging is only implemented for the move "
            f"handles, not for {kind}")


def toggle_copy(was_on):
    """Tap Alt during a drag. Returns the new copy-mode state.

    Trivial on purpose: the VALUE of having it here is that the rule -- tap to
    enter, tap again to leave -- is stated and tested in one place rather than
    implied by an `if` in the middle of the modal.
    """
    return not was_on


#: How long Alt must be DOWN for its release to leave copy mode again.
#:
#: Alt supports both gestures: a tap toggles copy mode, while a hold is momentary.
#:
#: A tap and a hold cannot be told apart at PRESS time, only at release, by how long
#: the key was down. That is the same shape `navigate.rmb_release_action` already uses
#: for the right button (click vs drag, decided at release), which is why this lives
#: next to the toggle rather than being improvised in the modal.
#:
#: The THRESHOLD is OURS -- the reference CAD application publishes no number. 250 ms deliberately equals
#: `navigate.DEFAULT_CONTEXT_MENU_DELAY_MS` so the app has ONE idea of how long a tap
#: is, rather than two that can drift apart.
ALT_HOLD_MS = 250


def alt_release_ends_copy(held_ms, hold_ms=ALT_HOLD_MS):
    """True when RELEASING Alt should leave copy mode.

    A HOLD (``held_ms >= hold_ms``) is momentary, so releasing ends it. A TAP is a
    toggle, so releasing changes nothing and copy mode persists until the next tap.
    Non-numeric input is treated as a tap -- the safe answer, because it leaves the
    user in the mode they can see and get out of by tapping.
    """
    try:
        held = float(held_ms)
    except (TypeError, ValueError):
        return False
    return held >= float(hold_ms)


# ---------------------------------------------------------------------------
# DRAG STRENGTH  (commands/gumball.htm, Gumball menu)
#
#   "Drag Strength -- Sets the amount of the gumball drag as a percentage of mouse
#    movement to control the speed of the gumball movement. The default 100% moves
#    the gumball consistently with the mouse. To fine-tune placing objects (such as
#    with control point editing) set the strength lower, so large hand/mouse
#    movements result in smaller gumball changes. When the control is closed, drag
#    strength is reset to 100%."
# ---------------------------------------------------------------------------

#: MEASURED: "The default 100%".
DEFAULT_DRAG_STRENGTH = 100.0

#: MEASURED: the help gives a percentage with no stated range, but 0 would freeze
#: the widget and a negative would invert it, neither of which the help describes.
#: Clamping at 1..1000 is OURS.
MIN_DRAG_STRENGTH = 1.0
MAX_DRAG_STRENGTH = 1000.0


def clamp_drag_strength(percent):
    """A usable drag strength, or None when `percent` is not a number.

    Refuses rather than clamping silently at the ends? No -- it CLAMPS, because the
    help presents this as a slider and a slider has ends. What it refuses is
    nonsense (None, text), because that is a caller bug rather than a user choice.
    """
    try:
        value = float(percent)
    except (TypeError, ValueError):
        return None
    return max(MIN_DRAG_STRENGTH, min(MAX_DRAG_STRENGTH, value))


def apply_drag_strength(delta, percent=DEFAULT_DRAG_STRENGTH):
    """Scale a mouse delta by the drag strength.

    At the documented default of 100 this is the identity, so the ordinary drag is
    bit-for-bit what it was before this existed -- which is the property that makes
    the feature safe to add.
    """
    scale = (clamp_drag_strength(percent) or DEFAULT_DRAG_STRENGTH) / 100.0
    if isinstance(delta, (int, float)):
        return delta * scale
    return tuple(c * scale for c in delta)


# ---------------------------------------------------------------------------
# RELOCATE / RESET  (commands/gumball.htm, Gumball menu)
#
#   "Relocate Gumball -- Drag to relocate gumball widget away from its default
#    position."
#   "Reset Gumball -- Restores the default placement and orientation for the
#    gumball."
#   "Move Gumball -- Double-click on an arrow to relocate Gumball along the
#    direction."  /  "Move gumball planar - Double click -- Double-click on a
#    Move 2D handle to relocate Gumball on the plane."
#
# So relocation is an OFFSET from the computed default (the bounding-box centre),
# and it survives until Reset. Keeping it as an offset rather than an absolute point
# matters: the default moves when the selection changes, and the reference CAD application's relocated
# gumball does not jump back to the box centre on its own.
# ---------------------------------------------------------------------------

ZERO_OFFSET = (0.0, 0.0, 0.0)


def relocated_origin(default_origin, offset):
    """The widget origin after a relocation `offset`."""
    if not offset or not any(offset):
        return tuple(default_origin)
    return (default_origin[0] + offset[0],
            default_origin[1] + offset[1],
            default_origin[2] + offset[2])


def relocate_offset(current_offset, delta):
    """Add a relocation `delta` to the offset already in force."""
    cur = current_offset or ZERO_OFFSET
    return (cur[0] + delta[0], cur[1] + delta[1], cur[2] + delta[2])


def is_relocated(offset):
    """True when the widget has been moved off its default position."""
    return bool(offset) and any(abs(c) > 1e-12 for c in offset)


# ---------------------------------------------------------------------------
# THE GUMBALL MENU  (the "menu ball" / bunny tail)
#
#   "Click on the circle to show the Gumball menu. The same menu can be accessed
#    from the Gumball pane on the status bar."
#   "The alternative way of showing the Gumball menu: Right-click and hold on any
#    part of the Gumball widget. When the page icon appears, release the right
#    mouse button."  (and the timing is the Options > Mouse right-button delay,
#    which `navigate.rmb_release_action` already implements)
#
# Every entry below is quoted from the help's own "Gumball menu" list, in its order.
# `implemented` is our honest record; a False entry is SHOWN and reports itself,
# because a menu that hides what the reference CAD application offers misrepresents the widget.
# ---------------------------------------------------------------------------

#: (label, key, implemented). The order is the help's.
MENU_ENTRIES = (
    ("Relocate Gumball", "relocate", True),
    ("Reset Gumball", "reset", True),
    ("AutoReset Gumball", "autoreset", True),
    ("Gumball On", "on", True),
    ("Gumball Off", "off", True),
    ("Align to CPlane", "align_cplane", True),
    ("Align to Object", "align_object", True),
    ("Align to World", "align_world", True),
    ("Align to View", "align_view", True),
    ("Snappy Dragging", "snappy", True),
    ("Smooth Dragging", "smooth", True),
    ("Merge faces after extrude", "merge_faces", False),
    ("Rotate View Around Gumball", "rotate_view_around", True),
    ("Drag Strength", "drag_strength", True),
    ("Settings...", "settings", False),
)

MENU_KEYS = tuple(key for _label, key, _impl in MENU_ENTRIES)


def menu_entry(key):
    """``(label, key, implemented)`` for `key`, or None."""
    for entry in MENU_ENTRIES:
        if entry[1] == key:
            return entry
    return None


def menu_is_implemented(key):
    entry = menu_entry(key)
    return bool(entry and entry[2])


def menu_not_implemented_message(key):
    """What to report for a menu entry we do not have."""
    entry = menu_entry(key)
    if entry is None:
        return f"Gumball: {key!r} is not a Gumball menu entry"
    return f"Gumball: {entry[0]} is not implemented yet"


# ---------------------------------------------------------------------------
# DRAGGING AND OBJECT SNAPS
#
#   "Snappy Dragging -- Object snaps are used while dragging."
#   "Smooth Dragging -- Object snaps are ignored while dragging."
# ---------------------------------------------------------------------------

#: Snappy dragging is the default. The setting is a two-state choice between using
#: object snaps and ignoring them, so one boolean represents it.
DEFAULT_SNAPPY_DRAGGING = True


#: The drag modes where "Snaps to object snap locations" has a meaning we can
#: honour. ORIGIN tracks a real world POINT as the drag runs, so a snap simply
#: replaces that point: the snapped point IS the new location.
#:
#: ROTATE is deliberately absent (owner report #157, OURS): object snaps jumping
#: around a rotation arc fought the angle the user was dragging. Rotation is
#: constrained by Shift angle steps instead (:func:`shift_rotate_angle`).
#:
#: MOVE axis arrows and PLANE squares do not snap. Axis snapping would project a snap
#: location onto the arrow and cause jumps; planar handles intentionally drag smoothly.
#:
#: The three SCALE modes are deliberately absent, and that is a SCOPE limit stated
#: out loud rather than an oversight: a scale drag consumes a RATIO and an object
#: snap supplies a LOCATION, so there is no honest reading of "snap to" for one.
#: the reference CAD application's option text says nothing about scaling either. Deciding it here, in one
#: pure place, is what stops the UI from quietly snapping a scale.
SNAPPY_MODES = (ORIGIN,)


def snappy_applies(mode):
    """True when "Snappy gumball" affects drag `mode`. See :data:`SNAPPY_MODES`."""
    return mode in SNAPPY_MODES


#: Shift-drag on a rotate arc snaps the angle to whole steps of this size. OURS
#: (owner report #157): the reference documentation is silent on Shift while
#: rotating, and the owner asked for 45-degree increments, not the 90-degree ortho angle.
SHIFT_ROTATE_STEP_DEG = 45.0


def shift_rotate_angle(total_rad, step_deg=SHIFT_ROTATE_STEP_DEG):
    """`total_rad` rounded to the nearest whole Shift step (radians in, radians out)."""
    inc = math.radians(step_deg)
    return round(total_rad / inc) * inc


def project_onto_axis(origin, axis_dir, point):
    """How far `point` lies along `axis_dir` from `origin`, signed. None if degenerate.

    An object snap hands back a world POINT, but a move-arrow drag is
    one-dimensional: the only thing it can consume is a distance along the arrow.
    So the snapped point is projected onto the axis line and the component ALONG
    the axis is what the drag uses -- exactly the constraint the arrow represents.
    Any part of the snap off the axis is discarded, which is why snapping a
    constrained move lands on the axis rather than on the snap point itself.

    Returns None for a zero-length axis: there is no "along" to measure, and
    returning 0.0 would silently read as "the snap is at the origin".
    """
    n = _unit(axis_dir) if axis_dir else None
    if n is None:
        return None
    return _dot(_sub(point, origin), n)


def relocate_drag_delta(kind, axis_dir, start_world, cursor_world):
    """Where a relocate gesture moves the widget, or None if the handle has none.

    MEASURED (commands/gumball.htm), both entries verbatim:

      "Move Gumball -- Double-click on an arrow to relocate Gumball along the
       DIRECTION. Move the mouse and click, or type a distance and press Enter."
      "Move gumball planar - Double click -- Double-click on a Move 2D handle to
       relocate Gumball ON THE PLANE."

    So the gesture is constrained exactly as that handle's ordinary drag is: an
    arrow contributes one axis, a Move-2D handle the plane it names. `axis_dir` is
    the arrow direction for :data:`MOVE` and the plane NORMAL for :data:`PLANE`,
    matching what the drag state already stores for each.

    Every other handle returns None. The help documents no relocate gesture for the
    rotation arcs, the scale handles or the origin, so falling back to a free move
    would be an invention -- and an invisible one, since it would look like it
    worked.
    """
    if kind == MOVE:
        d = project_onto_axis(start_world, axis_dir, cursor_world)
        n = _unit(axis_dir) if axis_dir else None
        if d is None or n is None:
            return None
        return (n[0] * d, n[1] * d, n[2] * d)
    if kind == PLANE:
        return plane_delta(axis_dir, start_world, cursor_world)
    return None


# ---------------------------------------------------------------------------
# TOOLTIPS  (commands/gumball.htm)
#
#   "To show tooltip for handle actions -- Point the mouse cursor to a handle to
#    show the tooltip for actions and modifier keys. The actions and modifier keys
#    can vary based on the selected object type."
#
# Each line below is transcribed from that page's per-handle sections. Only actions
# WE implement are listed as actions; the modifier keys the reference CAD application documents but we do
# not perform are named as not implemented, so the tooltip cannot promise more than
# the widget does.
# ---------------------------------------------------------------------------

TOOLTIPS = {
    MOVE: ("Drag to move along the axis",
           "Click to type a distance (Shift reverses)",
           "Tap Alt while dragging to copy",
           "Double-click to relocate the Gumball along the axis",
           "Ctrl to extrude along the axis"),
    PLANE: ("Drag to move on the plane",
            "Shift to Scale2D",
            "Tap Alt while dragging to copy",
            "Double-click to relocate the Gumball on the plane",
            "Ctrl to extrude on the plane"),
    ROTATE: ("Drag to rotate about the axis",
             "Click to type an angle",
             "Ctrl to loft between angles - not implemented"),
    SCALE: ("Drag to scale along the axis",
            "Shift to Scale3D",
            "Click to type a scale factor",
            "Ctrl to extrude face inward/outward"),
    ORIGIN: ("Drag to move freely",
             "Tap Alt while dragging to copy"),
    EXTRUDE_HANDLE: ("Drag to extrude along the axis",
                     "Ctrl to extrude open along the axis",
                     "Shift Both Sides - not implemented yet"),
    MENU: ("Click to open the Gumball menu",),
}


def tooltip(kind):
    """The tooltip lines for a handle `kind`, or () when it has none."""
    return tuple(TOOLTIPS.get(kind, ()))


def drag_label(kind, axis, amount):
    """Return an unambiguous one-line readout for a finished drag."""
    name = "xyz"[axis] if isinstance(axis, int) else "free"
    if kind == MOVE:
        return f"Gumball: moved {amount:g} along {name}"
    if kind == SCALE:
        return f"Gumball: scaled {amount:g} along {name}"
    if kind == ROTATE:
        return f"Gumball: rotated {math.degrees(amount):g} deg about {name}"
    if kind == PLANE:
        # `axis` is the axis the plane is NORMAL to, so name the two it spans.
        if isinstance(axis, int):
            spanned = "".join("xyz"[i] for i in
                              sorted(((axis + 1) % 3, (axis + 2) % 3)))
        else:
            spanned = "plane"
        return f"Gumball: moved {amount:g} in the {spanned} plane"
    if kind == SCALE_2D:
        if isinstance(axis, int):
            spanned = "".join("xyz"[i] for i in
                              sorted(((axis + 1) % 3, (axis + 2) % 3)))
        else:
            spanned = "plane"
        return f"Gumball: scaled {amount:g} in the {spanned} plane"
    if kind == SCALE_3D:
        return f"Gumball: scaled {amount:g} in three dimensions"
    if kind == ORIGIN:
        return "Gumball: moved freely on the construction plane"
    return f"Gumball: {kind}"
