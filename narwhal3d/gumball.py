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
import json as _json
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

#: Which modes we can actually perform and menu/tooltip tables live in Rust
#: (`native/ui_core/src/gumball_policy.rs`) and are exposed lazily via
#: :func:`__getattr__`.
_POLICY_TABLE_ATTRS = frozenset({
    "IMPLEMENTED_MODES", "EXTRUDE_MODES", "ALIGNMENTS", "NUMERIC_PROMPTS",
    "COPYABLE_KINDS", "MENU_ENTRIES", "MENU_KEYS", "SNAPPY_MODES", "TOOLTIPS",
})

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
    """The direction, from the widget origin, in which the Scale handle lies."""
    return _call_v3("narwhal_ui_gumball_scale_axis_direction", _c_v3(axis_dir))

#: Axis colours and the origin/menu colour live in Rust (`ui_gumball_widget.rs`).

#: Colour of the handle under the cursor / being dragged. OURS.
HIGHLIGHT_COLOR = (1.0, 0.85, 0.1, 1.0)


# ---------------------------------------------------------------------------
# where the widget sits
# ---------------------------------------------------------------------------

def plane_axes(plane):
    """The widget's three axes: the CPlane's x, y and normal, in that order.

    the reference CAD application: "Gumball widgets align to the construction plane xyz directions."
    """
    return (plane.xaxis, plane.yaxis, plane.zaxis)


def rotate_frame(plane, axis_dir, angle):
    """`plane` with its x and y axes turned `angle` radians about `axis_dir`."""
    lib = _library()
    if axis_dir is None:
        return plane
    ox, oy, rot = (_C.c_double * 3)(), (_C.c_double * 3)(), _C.c_uint32(0)
    _check_status(lib.narwhal_ui_gumball_rotate_frame_axes(
        _c_v3(plane.xaxis), _c_v3(plane.yaxis), _c_v3(axis_dir),
        float(angle), ox, oy, _C.byref(rot)), "narwhal_ui_gumball_rotate_frame_axes")
    if not rot.value:
        return plane
    return type(plane)(plane.origin, (ox[0], ox[1], ox[2]), (oy[0], oy[1], oy[2]))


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
    """The translation of a Move-2D drag: motion with the normal component removed."""
    has_n = 1 if normal else 0
    return _call_v3("narwhal_ui_gumball_plane_delta",
                    _c_v3(normal) if has_n else None, has_n,
                    _c_v3(start_world), _c_v3(cursor_world))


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


def mode_is_implemented(mode):
    """True if :func:`drag_mode` returned something we can actually perform."""
    return bool(_policy_eval(1, {"mode": mode})["implemented"])


def mode_not_implemented_message(mode, kind=None):
    """Explain an unavailable Narwhal Gumball mode without substituting behavior."""
    return _policy_eval(1, {"mode": mode, "kind": kind})["not_implemented_message"]


# ---------------------------------------------------------------------------
# numeric entry: click a handle, then type a value
# ---------------------------------------------------------------------------

NUMERIC_DISTANCE = "distance"
NUMERIC_ANGLE = "angle"
NUMERIC_FACTOR = "factor"


def _opt_axis_int(axis):
    return axis if isinstance(axis, int) and not isinstance(axis, bool) else None


def numeric_kind(mode):
    """What a typed number MEANS for `mode`, or None if none is documented."""
    return _policy_eval(2, {"mode": mode})["kind"]


def numeric_prompt(mode, axis=None):
    """The command-line prompt for a numeric-entry click, or None."""
    return _policy_eval(2, {"mode": mode, "axis": _opt_axis_int(axis)})["prompt"]


def numeric_not_available_message(mode):
    """Explain why a clicked handle cannot take a typed number."""
    return _policy_eval(2, {"mode": mode})["not_available_message"]


# ---------------------------------------------------------------------------
# alignment: which frame the widget's axes follow (GumballAlignment)
# ---------------------------------------------------------------------------

def canonical_alignment(name):
    """Map any casing of an alignment name to its declared spelling, or None."""
    arg = None if name is None else str(name)
    return _policy_eval(3, {"name": arg})["canonical"]


def frame_for_alignment(name, cplane_frame=None, world_frame=None,
                        view_frame=None, object_frame=None):
    """The frame the widget should use, or None if we cannot build it."""
    key = canonical_alignment(name)
    if key == "CPlane":
        return cplane_frame
    if key == "Object":
        return object_frame
    if key == "World":
        return world_frame
    if key == "View":
        return view_frame
    return None


def alignment_is_implemented(name):
    """True if `name` is an alignment we can actually honour."""
    arg = None if name is None else str(name)
    return bool(_policy_eval(3, {"name": arg})["implemented"])


def alignment_not_implemented_message(name, reason=None):
    """Explain an unavailable alignment without silently using another frame."""
    arg = None if name is None else str(name)
    return _policy_eval(3, {"name": arg, "reason": reason})["not_implemented_message"]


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
_policy_tables_cache = None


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
        _dp = _C.POINTER(_C.c_double)
        _u32p = _C.POINTER(_C.c_uint32)
        for name, args in (
            ("narwhal_ui_gumball_scale_axis_direction", [_dp, _dp]),
            ("narwhal_ui_gumball_rotate_frame_axes", [_dp, _dp, _dp, _C.c_double, _dp, _dp, _u32p]),
            ("narwhal_ui_gumball_plane_delta", [_dp, _C.c_uint32, _dp, _dp, _dp]),
            ("narwhal_ui_gumball_move_distance", [_dp, _dp, _C.c_double, _dp, _dp, _dp]),
            ("narwhal_ui_gumball_translation", [_dp, _C.c_double, _dp]),
            ("narwhal_ui_gumball_snapped_origin_delta", [_dp, _dp, _dp]),
            ("narwhal_ui_gumball_free_translation", [_dp, _dp, _dp]),
            ("narwhal_ui_gumball_rotate_angle", [_dp, _dp, _dp, _dp, _dp]),
            ("narwhal_ui_gumball_scale_factor", [_dp, _dp, _dp, _dp, _C.c_double, _dp]),
            ("narwhal_ui_gumball_scale_from_distance", [_C.c_double, _C.c_double, _C.c_double, _dp]),
            ("narwhal_ui_gumball_clamp_drag_strength", [_C.c_double, _C.c_uint32, _dp, _u32p]),
            ("narwhal_ui_gumball_apply_drag_strength", [_dp, _C.c_uint64, _C.c_double, _C.c_uint32, _dp]),
            ("narwhal_ui_gumball_relocated_origin", [_dp, _dp, _C.c_uint32, _dp]),
            ("narwhal_ui_gumball_relocate_offset", [_dp, _C.c_uint32, _dp, _dp]),
            ("narwhal_ui_gumball_is_relocated", [_dp, _C.c_uint32, _u32p]),
            ("narwhal_ui_gumball_shift_rotate_angle", [_C.c_double, _C.c_double, _dp]),
            ("narwhal_ui_gumball_project_onto_axis", [_dp, _dp, _dp, _dp, _u32p]),
            ("narwhal_ui_gumball_relocate_drag_delta", [_C.c_uint32, _dp, _C.c_uint32, _dp, _dp, _dp, _u32p]),
        ):
            fn = getattr(lib, name)
            fn.argtypes = args
            fn.restype = _C.c_uint32
        lib.narwhal_ui_gumball_policy_abi.argtypes = []
        lib.narwhal_ui_gumball_policy_abi.restype = _C.c_uint32
        if lib.narwhal_ui_gumball_policy_abi() != 1:
            raise GumballNativeError("narwhal_ui_gumball_policy_abi mismatch")
        lib.narwhal_ui_gumball_policy_eval.argtypes = [
            _C.c_uint32, _C.c_void_p, _C.c_size_t, _C.c_void_p, _C.c_size_t,
            _C.POINTER(_C.c_size_t)]
        lib.narwhal_ui_gumball_policy_eval.restype = _C.c_uint32
    except GumballNativeError:
        raise
    except Exception as exc:  # noqa: BLE001 -- refused by name below
        raise GumballNativeError(f"native Gumball widget unavailable: {exc}") from exc
    _bound = lib
    return lib


def _policy_eval(op, payload):
    lib = _library()
    raw = _json.dumps(payload, separators=(",", ":"), allow_nan=False).encode("utf-8")
    in_buf = _C.create_string_buffer(raw, len(raw)) if raw else None
    out_cap = 4096
    out_buf = _C.create_string_buffer(out_cap)
    required = _C.c_size_t(0)
    rc = lib.narwhal_ui_gumball_policy_eval(
        op, in_buf, len(raw), out_buf, out_cap, _C.byref(required))
    if rc == 3 and required.value > out_cap:
        out_cap = required.value
        out_buf = _C.create_string_buffer(out_cap)
        rc = lib.narwhal_ui_gumball_policy_eval(
            op, in_buf, len(raw), out_buf, out_cap, _C.byref(required))
    if rc != 0:
        raise GumballNativeError(
            f"narwhal_ui_gumball_policy_eval refused (op={op}, status={rc})")
    return _json.loads(out_buf.raw[:required.value].decode("utf-8"))


def _policy_tables():
    global _policy_tables_cache
    lib = _library()
    if _policy_tables_cache is not None and _policy_tables_cache[0] is lib:
        return _policy_tables_cache[1]
    raw = _policy_eval(0, {})
    parsed = {
        "IMPLEMENTED_MODES": frozenset(raw["implemented_modes"]),
        "EXTRUDE_MODES": frozenset(raw["extrude_modes"]),
        "ALIGNMENTS": dict(raw["alignments"]),
        "NUMERIC_PROMPTS": dict(raw["numeric_prompts"]),
        "COPYABLE_KINDS": frozenset(raw["copyable_kinds"]),
        "MENU_ENTRIES": tuple((lbl, key, impl) for lbl, key, impl in raw["menu_entries"]),
        "MENU_KEYS": tuple(raw["menu_keys"]),
        "SNAPPY_MODES": tuple(raw["snappy_modes"]),
        "TOOLTIPS": {k: tuple(v) for k, v in raw["tooltips"].items()},
    }
    _policy_tables_cache = (lib, parsed)
    return parsed


def __getattr__(name):
    if name in _POLICY_TABLE_ATTRS:
        return _policy_tables()[name]
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


def _v3(v):
    return (float(v[0]), float(v[1]), float(v[2]))


def _c_v3(v):
    return (_C.c_double * 3)(float(v[0]), float(v[1]), float(v[2]))


def _c_v2(v):
    return (_C.c_double * 2)(float(v[0]), float(v[1]))


def _check_status(status, name):
    if status != 0:
        raise GumballNativeError(f"{name} refused input (status={status})")


def _call_v3(name, *args):
    out = (_C.c_double * 3)()
    _check_status(getattr(_library(), name)(*args, out), name)
    return (out[0], out[1], out[2])


def _call_f64(name, *args):
    out = _C.c_double(0.0)
    _check_status(getattr(_library(), name)(*args, _C.byref(out)), name)
    return out.value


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
# drag math -- thin ctypes wrappers into Rust (`native/ui_core`)
# ---------------------------------------------------------------------------

def move_distance(axis_start_2d, axis_end_2d, axis_world_length,
                  mouse_start, mouse_now):
    """How far along its axis a Move/Scale drag has travelled, in world units."""
    _library()
    if None in (axis_start_2d, axis_end_2d, mouse_start, mouse_now) or axis_world_length is None:
        return 0.0
    return _call_f64("narwhal_ui_gumball_move_distance",
                     _c_v2(axis_start_2d), _c_v2(axis_end_2d), float(axis_world_length),
                     _c_v2(mouse_start), _c_v2(mouse_now))


def translation(axis_dir, distance):
    """The world delta for moving `distance` along `axis_dir`."""
    return _call_v3("narwhal_ui_gumball_translation", _c_v3(axis_dir), float(distance))


def snapped_origin_delta(widget_origin, snap_point):
    """The translation that puts the widget ORIGIN directly on a snap."""
    _library()
    if widget_origin is None or snap_point is None:
        return (0.0, 0.0, 0.0)
    return _call_v3("narwhal_ui_gumball_snapped_origin_delta",
                    _c_v3(widget_origin), _c_v3(snap_point))


def free_translation(start_world, cursor_world):
    """The world delta for an ORIGIN-handle drag."""
    _library()
    if start_world is None or cursor_world is None:
        return (0.0, 0.0, 0.0)
    return _call_v3("narwhal_ui_gumball_free_translation",
                    _c_v3(start_world), _c_v3(cursor_world))


def rotate_angle(origin, axis_dir, start_world, cursor_world):
    """The signed angle (radians) a Rotate drag has swept about `axis_dir`."""
    _library()
    if None in (origin, axis_dir, start_world, cursor_world):
        return 0.0
    return _call_f64("narwhal_ui_gumball_rotate_angle", _c_v3(origin),
                     _c_v3(axis_dir), _c_v3(start_world), _c_v3(cursor_world))


def scale_factor(origin, axis_dir, start_world, cursor_world, minimum=1e-4):
    """The Scale1D factor for a drag, about the gumball origin."""
    _library()
    if None in (origin, axis_dir, start_world, cursor_world):
        return 1.0
    return _call_f64("narwhal_ui_gumball_scale_factor", _c_v3(origin), _c_v3(axis_dir),
                     _c_v3(start_world), _c_v3(cursor_world), float(minimum))


def scale_from_distance(start_distance, travelled, minimum=1e-4):
    """Scale1D factor from an axis distance and how far the drag moved along it."""
    _library()
    if start_distance is None:
        return 1.0
    return _call_f64("narwhal_ui_gumball_scale_from_distance",
                     float(start_distance), float(travelled), float(minimum))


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

def copy_is_available(kind):
    """Whether Alt-tap copy works for a drag of `kind`."""
    return bool(_policy_eval(4, {"kind": kind})["available"])


def copy_not_available_message(kind):
    """Why Alt-tap copy is refused for `kind`."""
    return _policy_eval(4, {"kind": kind})["not_available_message"]


def toggle_copy(was_on):
    """Tap Alt during a drag. Returns the new copy-mode state."""
    return bool(_policy_eval(5, {"was_on": bool(was_on)})["copy_on"])


#: How long Alt must be DOWN for its release to leave copy mode again. OURS.
ALT_HOLD_MS = 250


def alt_release_ends_copy(held_ms, hold_ms=ALT_HOLD_MS):
    """True when RELEASING Alt should leave copy mode."""
    if isinstance(held_ms, bool):
        arg = int(held_ms)
    elif isinstance(held_ms, (int, float)):
        arg = float(held_ms) if math.isfinite(held_ms) else None
    elif held_ms is None or isinstance(held_ms, str):
        arg = held_ms
    else:
        arg = str(held_ms)
    return bool(_policy_eval(6, {"held_ms": arg, "hold_ms": float(hold_ms)})["ends_copy"])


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
    """A usable drag strength, or None when `percent` is not a number."""
    lib = _library()
    try:
        value = float(percent)
    except (TypeError, ValueError):
        return None
    out = _C.c_double(0.0)
    valid = _C.c_uint32(0)
    _check_status(
        lib.narwhal_ui_gumball_clamp_drag_strength(value, 1, _C.byref(out), _C.byref(valid)),
        "narwhal_ui_gumball_clamp_drag_strength",
    )
    return out.value if valid.value else None


def apply_drag_strength(delta, percent=DEFAULT_DRAG_STRENGTH):
    """Scale a mouse delta by the drag strength."""
    lib = _library()
    try:
        pct = float(percent)
        has_pct = 1
    except (TypeError, ValueError):
        pct = 0.0
        has_pct = 0
    if isinstance(delta, (int, float)):
        buf_in = (_C.c_double * 1)(float(delta))
        buf_out = (_C.c_double * 1)()
        _check_status(
            lib.narwhal_ui_gumball_apply_drag_strength(buf_in, 1, pct, has_pct, buf_out),
            "narwhal_ui_gumball_apply_drag_strength",
        )
        return buf_out[0]
    vals = [float(c) for c in delta]
    n = len(vals)
    if n == 0:
        return ()
    buf_in = (_C.c_double * n)(*vals)
    buf_out = (_C.c_double * n)()
    _check_status(
        lib.narwhal_ui_gumball_apply_drag_strength(buf_in, n, pct, has_pct, buf_out),
        "narwhal_ui_gumball_apply_drag_strength",
    )
    return tuple(buf_out[i] for i in range(n))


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
    has_off = 1 if offset else 0
    return _call_v3("narwhal_ui_gumball_relocated_origin",
                    _c_v3(default_origin), _c_v3(offset) if has_off else None, has_off)


def relocate_offset(current_offset, delta):
    """Add a relocation `delta` to the offset already in force."""
    has_cur = 1 if current_offset else 0
    return _call_v3("narwhal_ui_gumball_relocate_offset",
                    _c_v3(current_offset) if has_cur else None, has_cur, _c_v3(delta))


def is_relocated(offset):
    """True when the widget has been moved off its default position."""
    has_off = 1 if offset else 0
    out = _C.c_uint32(0)
    _check_status(_library().narwhal_ui_gumball_is_relocated(
        _c_v3(offset) if has_off else None, has_off, _C.byref(out)),
        "narwhal_ui_gumball_is_relocated")
    return bool(out.value)


def menu_entry(key):
    """``(label, key, implemented)`` for `key`, or None."""
    entry = _policy_eval(8, {"key": key})["entry"]
    return None if entry is None else tuple(entry)


def menu_is_implemented(key):
    return bool(_policy_eval(8, {"key": key})["implemented"])


def menu_not_implemented_message(key):
    """What to report for a menu entry we do not have."""
    return _policy_eval(8, {"key": key})["not_implemented_message"]


def menu_rows(enabled, snappy, alignment, drag_strength, is_relocated_flag,
              autoreset, rotate_view_around):
    """Rendered Gumball menu rows from Rust policy."""
    return _policy_eval(9, {
        "enabled": bool(enabled),
        "snappy": bool(snappy),
        "alignment": str(alignment),
        "drag_strength": float(drag_strength),
        "is_relocated": bool(is_relocated_flag),
        "autoreset": bool(autoreset),
        "rotate_view_around": bool(rotate_view_around),
    })["rows"]


def menu_action(key, is_relocated_flag=False):
    """Structured Gumball menu action plan from Rust policy."""
    return _policy_eval(10, {"key": key, "is_relocated": bool(is_relocated_flag)})


DEFAULT_SNAPPY_DRAGGING = True


def snappy_applies(mode):
    """True when "Snappy gumball" affects drag `mode`."""
    return bool(_policy_eval(1, {"mode": mode})["snappy_applies"])


#: Shift-drag on a rotate arc snaps the angle to whole steps of this size. OURS.
SHIFT_ROTATE_STEP_DEG = 45.0


def shift_rotate_angle(total_rad, step_deg=SHIFT_ROTATE_STEP_DEG):
    """`total_rad` rounded to the nearest whole Shift step (radians in, radians out)."""
    return _call_f64("narwhal_ui_gumball_shift_rotate_angle",
                     float(total_rad), float(step_deg))


def project_onto_axis(origin, axis_dir, point):
    """How far `point` lies along `axis_dir` from `origin`, signed. None if degenerate."""
    lib = _library()
    if not axis_dir:
        return None
    out, valid = _C.c_double(0.0), _C.c_uint32(0)
    _check_status(lib.narwhal_ui_gumball_project_onto_axis(
        _c_v3(origin), _c_v3(axis_dir), _c_v3(point), _C.byref(out), _C.byref(valid)),
        "narwhal_ui_gumball_project_onto_axis")
    return out.value if valid.value else None


def relocate_drag_delta(kind, axis_dir, start_world, cursor_world):
    """Where a relocate gesture moves the widget, or None if the handle has none."""
    lib = _library()
    code = _KIND_CODES.get(kind)
    if code is None:
        return None
    has_dir = 1 if axis_dir else 0
    out, valid = (_C.c_double * 3)(), _C.c_uint32(0)
    _check_status(lib.narwhal_ui_gumball_relocate_drag_delta(
        code, _c_v3(axis_dir) if has_dir else None, has_dir,
        _c_v3(start_world), _c_v3(cursor_world), out, _C.byref(valid)),
        "narwhal_ui_gumball_relocate_drag_delta")
    return (out[0], out[1], out[2]) if valid.value else None


def double_click_step(last_time, last_key, key, now, window_seconds):
    """Evaluate the double-click timing window in Rust."""
    return _policy_eval(13, {
        "last_time": float(last_time),
        "last_key": last_key,
        "key": key,
        "now": float(now),
        "window_seconds": float(window_seconds),
    })


def relocate_begin_prompt(kind, label=None):
    """Return the relocate begin prompt for `kind`, or None if unsupported."""
    return _policy_eval(14, {"step": "begin", "kind": kind, "label": label})["prompt"]


def relocate_commit_message(kind, axis, offset, angle_rad=0.0):
    """Return the relocate commit log message from Rust policy."""
    return _policy_eval(14, {
        "step": "commit",
        "kind": kind,
        "axis": _opt_axis_int(axis),
        "offset": list(_v3(offset)),
        "angle_rad": float(angle_rad),
    })["message"]


def tooltip(kind):
    """The tooltip lines for a handle `kind`, or () when it has none."""
    return tuple(_policy_eval(11, {"kind": kind})["lines"])


def drag_label(kind, axis, amount):
    """Return an unambiguous one-line readout for a finished drag."""
    return _policy_eval(12, {
        "kind": kind,
        "axis": _opt_axis_int(axis),
        "amount": float(amount),
    })["label"]
