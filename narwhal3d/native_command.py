"""Host glue for native command sessions (native/command_core, #203/#205).

Why Python: the document, OCCT masters and Undo snapshots are still Python-owned, so
the host side of an acknowledged effect must run here until #207/#234 move them.
This module only marshals records: Rust owns the protocol, parsing and messages.
The library is the shipped application core; there is no Python fallback.
"""
from __future__ import annotations

import collections
import ctypes
import weakref

from . import native_document_session

ABI = 1
COMMAND_POINT, COMMAND_DELETE, COMMAND_HIDE, COMMAND_LOCK, COMMAND_SHOW, COMMAND_UNLOCK = 1, 2, 3, 4, 5, 6
COMMAND_MOVE, COMMAND_LINE, COMMAND_COPY, COMMAND_ROTATE, COMMAND_SCALE, COMMAND_MIRROR = range(7, 13)
COMMAND_CIRCLE, COMMAND_BOX, COMMAND_CYLINDER, COMMAND_ARC, COMMAND_POLYGON = 13, 14, 15, 16, 19
COMMAND_ELLIPSE = 17
COMMAND_RECTANGLE = 26
COMMAND_PLANE = 27
COMMAND_PIPE = 28
COMMAND_REVOLVE = 29
COMMAND_ARRAY = 30
COMMAND_ARRAY_POLAR = 31
COMMAND_DIVIDE = 32
COMMAND_EXTEND = 33
COMMAND_SPLIT = 34
COMMAND_ARRAY_LINEAR = 35
COMMAND_SCALE2D, COMMAND_SCALE1D, COMMAND_ROTATE3D = 36, 37, 38
COMMAND_OFFSET = 44
COMMAND_CURVATURE = 45
COMMAND_CRV_DEVIATION = 46
COMMAND_JOIN = 42
COMMAND_BOOLEAN_UNION, COMMAND_BOOLEAN_DIFFERENCE, COMMAND_BOOLEAN_INTERSECTION = 20, 21, 22
COMMAND_FILLET_EDGE, COMMAND_CHAMFER_EDGE = 24, 25
COMMAND_EXTRUDE_CRV = 18
COMMAND_LOFT = 23
INPUT_ENTER, INPUT_CANCEL, INPUT_TEXT, INPUT_POINT, INPUT_TEXT_CURSOR = 1, 2, 3, 4, 6
INPUT_CURVE_POINT = 7  # point on a curve + a vector: Rectangle's tangent, ExtrudeCrv's plane normal
INPUT_UNKNOWN_NAMES = 8  # Loft: unknown typed document names
INPUT_NURBS_CURVE = 9  # nc_session_feed_curve: one named curve's exact NURBS data
CURVE_CLOSED, CURVE_NOT_A_CURVE, CURVE_NO_NURBS, CURVE_MISSING = 1, 2, 4, 8
CURVE_KIND_POLYLINE, CURVE_KIND_ARC, CURVE_SEGMENT_START, CURVE_SEGMENT_END = 16, 32, 64, 128
CURVE_SINGLE_SURFACE = 256
OUT_CURVE_NURBS, OUT_CURVE_LINE, OUT_CURVE_ARC, OUT_CURVE_POLYLINE = 0, 1, 2, 3
OUT_JOIN_NEW, OUT_JOIN_MERGE, OUT_JOIN_JOINED = 0, 1, 2
OUT_CURVE_SOURCE = 1
PROMPT, EFFECT, DONE, CANCELLED, FAILED = 1, 2, 3, 4, 5
CONTINUE = 6  # the effect's outcome was accepted and the session keeps prompting (Trim)
EFFECT_CREATE_POINT, EFFECT_DELETE_OBJECTS = 1, 2
EFFECT_HIDE_OBJECTS, EFFECT_LOCK_OBJECTS, EFFECT_SHOW_HIDDEN, EFFECT_UNLOCK_LOCKED = 3, 4, 5, 6
EFFECT_TRANSLATE_OBJECTS, EFFECT_CREATE_LINE, EFFECT_COPY_OBJECTS = 7, 8, 9
EFFECT_TRANSFORM_OBJECTS, EFFECT_COPY_TRANSFORMED, EFFECT_CREATE_CIRCLE = 10, 11, 12
EFFECT_RIGID_TRANSFORM_OBJECTS, EFFECT_COPY_RIGID_TRANSFORMED = 13, 14
EFFECT_CREATE_BOX, EFFECT_CREATE_CYLINDER, EFFECT_CREATE_ARC = 15, 16, 17
EFFECT_CREATE_ELLIPSE = 18
EFFECT_CREATE_POLYGON, EFFECT_CREATE_POLYGON_POLYLINE = 20, 21
EFFECT_BOOLEAN_UNION, EFFECT_BOOLEAN_DIFFERENCE, EFFECT_BOOLEAN_INTERSECTION = 22, 23, 24
EFFECT_FILLET_EDGES, EFFECT_CHAMFER_EDGES = 26, 27
BEVEL_TRIM_AND_JOIN, BEVEL_REPLACE_INPUT, BEVEL_REMEMBER_SELECTION = 1, 2, 4  # effect flags
(BEVEL_REMOVE, BEVEL_ADD, BEVEL_SET_BOTH, BEVEL_SET_START, BEVEL_SET_END, BEVEL_RESTORE_START,
 BEVEL_RESTORE_END, BEVEL_END_QUERY, BEVEL_BEGIN_EDIT, BEVEL_COMMIT_EDIT, BEVEL_DOCUMENT_ANGLE,
 BEVEL_DOCUMENT_GAP) = (-1, *range(1, 12))
BEVEL_PICK_EDGES, BEVEL_PICK_FACE, BEVEL_PICK_EDIT, BEVEL_PICK_PREVIOUS = range(4)
BevelState = collections.namedtuple(
    "BevelState", "edit_handles pick pending_option show preview trim_and_join auto_chain editing "
    "chain_open continuity direction next_size angle_tolerance gap_tolerance edges")
EFFECT_EXTRUDE_CRV = 19
EXTRUDE_BOTH_SIDES, EXTRUDE_SOLID, EXTRUDE_DELETE_INPUT, EXTRUDE_SPLIT_AT_TANGENTS, EXTRUDE_TO_BOUNDARY = 1, 2, 4, 8, 16
EFFECT_CREATE_LOFT = 25
LOFT_STYLES = ("Normal", "Loose", "Tight", "Straight", "Uniform")
POLYGON_FLAG_INSCRIBED, POLYGON_FLAG_EDGE, POLYGON_FLAG_STAR, POLYGON_FLAG_FLIP = 1, 2, 4, 8
LINE_MODE_PLAIN, LINE_MODE_VERTICAL, LINE_MODE_ANGLED, LINE_MODE_FOUR_POINT, LINE_MODE_BISECTOR = 0, 1, 2, 3, 4
LINE_FLAG_BOTH_SIDES, LINE_FLAG_HAS_AXIS = 1, 2
LINE_ARG_NONE, LINE_ARG_POINT, LINE_ARG_NUMBER = 0, 1, 2
REPLY_CLEAR_SELECTION = 1
EFFECT_CREATE_RECTANGLE = 28
EFFECT_CREATE_PLANAR_SURFACE = 29
EFFECT_CREATE_PIPE = 30
# NcPipeState (#231): role, flags and the effect's cap/blend numbering.
PIPE_ROLE_SELECT, PIPE_ROLE_START, PIPE_ROLE_SECOND_START, PIPE_ROLE_END = 0, 1, 2, 3
PIPE_ROLE_SECOND_END, PIPE_ROLE_STATION_POINT, PIPE_ROLE_STATION_SIZE = 4, 5, 6
PIPE_THICK, PIPE_DIAMETER, PIPE_MULTIPLE, PIPE_ESCAPE_COMMITS = 1, 2, 4, 8
PIPE_HAS_START, PIPE_HAS_END, PIPE_OUTPUT_SUBD = 16, 32, 64
PIPE_EFFECT_THICK, PIPE_EFFECT_TAPERED = 1, 2
PIPE_CAPS, PIPE_BLENDS = ("None", "Flat", "Round"), ("Local", "Global")
EFFECT_CREATE_REVOLVE = 31
# NcRevolveState (#52) flags and the effect's flag row.
REVOLVE_FULL_CIRCLE, REVOLVE_DELETE_INPUT, REVOLVE_SPLIT_AT_TANGENTS = 1, 2, 4
REVOLVE_HAS_AXIS_START, REVOLVE_HAS_AXIS_END, REVOLVE_HAS_START_ANGLE = 8, 16, 32
REVOLVE_EFFECT_SPLIT_AT_TANGENTS, REVOLVE_EFFECT_DELETE_INPUT = 1, 2
EFFECT_CREATE_ARRAY = 32
# NcArrayState (#006): the accept role and the flags.
ARRAY_ROLE_ACCEPT = 9
ARRAY_HAS_CORNER, ARRAY_HAS_X, ARRAY_HAS_Y, ARRAY_HAS_Z = 1, 2, 4, 8
EFFECT_CREATE_ARRAY_POLAR = 33
ARRAY_POLAR_HAS_CENTER, ARRAY_POLAR_HAS_COUNT, ARRAY_POLAR_HAS_FILL = 1, 2, 4
EFFECT_CREATE_DIVIDE = 34
EFFECT_CREATE_EXTEND = 35
EFFECT_CREATE_SPLIT = 36
SPLIT_ROLE_SELECT, SPLIT_ROLE_POINTS, SPLIT_ROLE_CURVES, SPLIT_ROLE_ISOCURVE = 0, 1, 2, 3
SPLIT_ROLE_OPTION = 4
SPLIT_SHRINK, SPLIT_DIRECTION_V, SPLIT_DIRECTION_BOTH = 4, 8, 16
SPLIT_ITEM_CURVE, SPLIT_ITEM_SURFACE, SPLIT_ITEM_ISOCURVE = 0, 1, 2
COMMAND_TRIM, EFFECT_TRIM_CURVES = 43, 42
TRIM_ROLE_SELECT, TRIM_ROLE_PICK, TRIM_ROLE_CURVES, TRIM_ROLE_TARGET = 0, 1, 2, 3
TRIM_ITEM_CURVE, TRIM_ITEM_SURFACE, TRIM_JOINED = 0, 1, 1
COMMAND_FILLET, COMMAND_CHAMFER = 40, 41
EFFECT_CREATE_FILLET_CURVES, EFFECT_CREATE_CHAMFER_CURVES = 39, 40
CORNER_ROLE_CURVES, CORNER_REPLACE, CORNER_DELETE, CORNER_ADD_CORNER = 2, 1, 2, 1
EXTEND_ROLE_ANSWER, EXTEND_ROLE_CURVES = 0, 2
EFFECT_CREATE_ARRAY_LINEAR = 37
EFFECT_CREATE_OFFSET_CURVE = 43
EFFECT_JOIN_CURVES = 41
# Offset's NcDivideState / effect flags (native/command_core/src/offset.rs).
(OFFSET_LOOSE, OFFSET_TRIM, OFFSET_BOTH_SIDES, OFFSET_IN_CPLANE, OFFSET_OUTPUT_LAYER_INPUT,
 OFFSET_OUTPUT_LAYER_EXPLICIT) = 1, 2, 4, 8, 16, 32
ARRAY_LINEAR_HAS_COUNT, ARRAY_LINEAR_HAS_FIRST, ARRAY_LINEAR_PREVIEW = 1, 2, 4
DIVIDE_ROLE_SELECT, DIVIDE_ROLE_VALUE, DIVIDE_ROLE_CURVES, DIVIDE_ROLE_SUBCRV = 0, 1, 2, 3
(DIVIDE_LENGTH, DIVIDE_CHORD, DIVIDE_SPLIT, DIVIDE_DELETE_REMAINDER, DIVIDE_MARK_ENDS,
 DIVIDE_GROUP_OUTPUT, DIVIDE_SUBCRV) = 1, 2, 4, 8, 16, 32, 64
DIVIDE_EFFECT_SPLIT, DIVIDE_EFFECT_GROUP = 1, 2
EFFECT_MARK_CURVATURE = 44
CURVATURE_TARGET_CURVE, CURVATURE_TARGET_SURFACE = 1, 2
CURVATURE_FLAG_RATIONAL, CURVATURE_FLAG_CLOSED_U, CURVATURE_FLAG_CLOSED_V = 1, 2, 4
# NcCrvDeviationState (#977): role and flags.
(CRV_DEV_ROLE_FIRST, CRV_DEV_ROLE_SECOND, CRV_DEV_ROLE_CURVES,
 CRV_DEV_ROLE_SUBCRV, CRV_DEV_ROLE_SHOWING) = 0, 1, 2, 3, 4
CRV_DEV_SUBCRV_ACTIVE, CRV_DEV_SUBCRV_FIRST, CRV_DEV_SUBCRV_SECOND, CRV_DEV_HAS_RESULT = 1, 2, 4, 8
RECT_MODE_DEFAULT, RECT_MODE_CENTER, RECT_MODE_3POINT, RECT_MODE_VERTICAL = 0, 1, 2, 3
RECT_MODE_EDGE_MIDPOINT, RECT_MODE_AROUND_CURVE = 4, 5
(RECT_STEP_FIRST_CORNER, RECT_STEP_OTHER_OR_LENGTH, RECT_STEP_WIDTH,
 RECT_STEP_CENTER, RECT_STEP_CENTER_CORNER,
 RECT_STEP_3POINT_CORNER1, RECT_STEP_3POINT_CORNER2, RECT_STEP_3POINT_OPPOSITE,
 RECT_STEP_VERT_START, RECT_STEP_VERT_END, RECT_STEP_VERT_HEIGHT, RECT_STEP_VERT_SIDE,
 RECT_STEP_ROUNDED_RADIUS, RECT_STEP_EDGE_MIDPOINT, RECT_STEP_EDGE_END, RECT_STEP_EDGE_OPPOSITE,
 RECT_STEP_CURVE_SELECT, RECT_STEP_CURVE_CENTER, RECT_STEP_CURVE_CORNER) = range(19)
RECT_FLAG_ROUNDED, RECT_FLAG_STEP_DISTANCE, RECT_FLAG_PERMITS_ORTHO = 1, 2, 4
RECT_FLAG_HAS_TYPED_LENGTH, RECT_FLAG_HAS_VERT_HEIGHT, RECT_FLAG_STEP_OBJECTS = 8, 16, 32
RectangleState = collections.namedtuple("RectangleState",
                                        "mode step flags scalar points step_index steps")
APPLIED, FAILED_OUTCOME, CANCELLED_OUTCOME = 1, 2, 3
MALFORMED, CAPACITY, UNSUPPORTED = 1, 3, 10
_TEXT = 4096
_Bytes = ctypes.POINTER(ctypes.c_uint8)


class _Session(ctypes.Structure):
    _fields_ = [("slot", ctypes.c_uint32), ("generation", ctypes.c_uint32)]


class _Text(ctypes.Structure):
    _fields_ = [("text", _Bytes), ("len", ctypes.c_size_t)]


class _Names(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("effect", ctypes.c_uint64),
                ("count", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("names", _Bytes), ("names_capacity", ctypes.c_size_t), ("names_len", ctypes.c_size_t)]


class _EffectCurve(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("effect", ctypes.c_uint64)] + [
        (n, ctypes.c_uint32) for n in (
            "index", "count", "kind", "join", "group", "flags", "degree", "rational")] + [
        ("knots", ctypes.POINTER(ctypes.c_double)), ("knot_capacity", ctypes.c_size_t),
        ("knot_count", ctypes.c_size_t),
        ("cvs", ctypes.POINTER(ctypes.c_double)), ("cv_capacity", ctypes.c_size_t),
        ("cv_count", ctypes.c_size_t)]


_PREVIEW = collections.namedtuple("_Preview", "request effect")(0, 0)
EffectCurve = collections.namedtuple(
    "EffectCurve", "kind join group flags degree rational knots cvs")


class _Points(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("effect", ctypes.c_uint64),
                ("count", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("points", ctypes.POINTER(ctypes.c_double * 3)), ("points_capacity", ctypes.c_size_t)]


class _PolygonState(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("step_index", ctypes.c_uint32), ("pending_option", ctypes.c_uint32),
                ("num_sides", ctypes.c_uint32), ("flags", ctypes.c_uint32),
                ("point_count", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("points", (ctypes.c_double * 3) * 2)]


PolygonState = collections.namedtuple(
    "PolygonState", "step_index pending_option num_sides inscribed edge star flip points")


class _RectangleState(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("mode", ctypes.c_uint32), ("step", ctypes.c_uint32),
                ("flags", ctypes.c_uint32), ("point_count", ctypes.c_uint32),
                ("scalar", ctypes.c_double), ("points", (ctypes.c_double * 3) * 4),
                ("step_index", ctypes.c_uint32), ("step_count", ctypes.c_uint32),
                ("steps", ctypes.c_uint32 * 8)]


class _ExtrudeState(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("step_index", ctypes.c_uint32), ("step_count", ctypes.c_uint32),
                ("pending_option", ctypes.c_uint32), ("flags", ctypes.c_uint32),
                ("direction_index", ctypes.c_uint32), ("base_index", ctypes.c_uint32),
                ("name_count", ctypes.c_uint32), ("point_count", ctypes.c_uint32),
                ("reserved", ctypes.c_uint32 * 2), ("default_distance", ctypes.c_double),
                ("names", _Bytes), ("names_capacity", ctypes.c_size_t), ("names_len", ctypes.c_size_t),
                ("points", ctypes.POINTER(ctypes.c_double * 3)), ("points_capacity", ctypes.c_size_t)]


class _PipeState(ctypes.Structure):
    _fields_ = [(n, ctypes.c_uint32) for n in (
        "version", "size", "role", "step_index", "step_count", "pending_option", "flags",
        "cap", "blend", "station_count", "name_count", "reserved")] + [
        ("start_radius", ctypes.c_double), ("end_radius", ctypes.c_double),
        ("names", _Bytes), ("names_capacity", ctypes.c_size_t), ("names_len", ctypes.c_size_t)]


class _ArrayState(ctypes.Structure):
    _fields_ = [(n, ctypes.c_uint32) for n in (
        "version", "size", "role", "step_index", "step_count", "flags")] + [
        ("counts", ctypes.c_uint32 * 3), ("name_count", ctypes.c_uint32),
        ("spacings", ctypes.c_double * 3), ("corner", ctypes.c_double * 3),
        ("names", _Bytes), ("names_capacity", ctypes.c_size_t), ("names_len", ctypes.c_size_t)]


ArrayState = collections.namedtuple(
    "ArrayState", "role step_index step_count flags counts spacings corner names")


class _ArrayPolarState(ctypes.Structure):
    _fields_ = [(n, ctypes.c_uint32) for n in (
        "version", "size", "step_index", "step_count", "flags", "count", "name_count",
        "reserved")] + [
        ("center", ctypes.c_double * 3), ("fill", ctypes.c_double),
        ("names", _Bytes), ("names_capacity", ctypes.c_size_t), ("names_len", ctypes.c_size_t)]


ArrayPolarState = collections.namedtuple(
    "ArrayPolarState", "step_index step_count flags count center fill names")


class _ArrayLinearState(ctypes.Structure):
    _fields_ = [(n, ctypes.c_uint32) for n in (
        "version", "size", "step_index", "step_count", "flags", "count", "name_count",
        "reserved")] + [("first", ctypes.c_double * 3), ("names", _Bytes),
                        ("names_capacity", ctypes.c_size_t), ("names_len", ctypes.c_size_t)]


ArrayLinearState = collections.namedtuple(
    "ArrayLinearState", "step_index step_count flags count first names")


class _DivideState(ctypes.Structure):
    _fields_ = [(n, ctypes.c_uint32) for n in (
        "version", "size", "step_index", "step_count", "role", "flags", "name_count",
        "curve_count")] + [
        ("value", ctypes.c_double),
        ("names", _Bytes), ("names_capacity", ctypes.c_size_t), ("names_len", ctypes.c_size_t)]


DivideState = collections.namedtuple(
    "DivideState", "step_index step_count role flags curve_count value names")


class _CrvDeviationInterval(ctypes.Structure):
    _fields_ = [(n, ctypes.c_double) for n in (
        "u_start", "u_end", "min_distance", "max_distance")] + [
        (n, ctypes.c_double * 3) for n in (
            "start_a", "start_b", "end_a", "end_b", "min_a", "min_b", "max_a", "max_b")] + [
        (n, ctypes.c_double) for n in ("min_u", "min_v", "max_u", "max_v")]


class _CrvDeviationState(ctypes.Structure):
    _fields_ = [(n, ctypes.c_uint32) for n in (
        "version", "size", "step_index", "step_count", "role", "flags", "name_count",
        "curve_count", "interval_count", "reserved")] + [
        ("min_distance", ctypes.c_double), ("max_distance", ctypes.c_double),
        ("names", _Bytes), ("names_capacity", ctypes.c_size_t), ("names_len", ctypes.c_size_t),
        ("intervals", ctypes.POINTER(_CrvDeviationInterval)), ("intervals_capacity", ctypes.c_size_t)]


CrvDeviationInterval = collections.namedtuple(
    "CrvDeviationInterval",
    "u_start u_end min_distance max_distance start_a start_b end_a end_b "
    "min_a min_b max_a max_b min_u min_v max_u max_v")
CrvDeviationState = collections.namedtuple(
    "CrvDeviationState",
    "step_index step_count role flags curve_count min_distance max_distance names intervals")


class _RevolveState(ctypes.Structure):
    _fields_ = [(n, ctypes.c_uint32) for n in (
        "version", "size", "step_index", "step_count", "pending_option", "flags", "name_count",
        "reserved")] + [
        ("axis_start", ctypes.c_double * 3), ("axis_end", ctypes.c_double * 3),
        ("start_angle", ctypes.c_double),
        ("names", _Bytes), ("names_capacity", ctypes.c_size_t), ("names_len", ctypes.c_size_t)]


RevolveState = collections.namedtuple(
    "RevolveState", "step_index step_count pending_option flags axis_start axis_end start_angle "
    "names")


PipeState = collections.namedtuple(
    "PipeState", "role step_index step_count pending_option flags cap blend station_count "
    "start_radius end_radius names")


ExtrudeState = collections.namedtuple(
    "ExtrudeState", "step_index step_count pending_option flags direction_index base_index "
    "default_distance names points")


class _LineState(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("step_index", ctypes.c_uint32), ("pending_option", ctypes.c_uint32),
                ("mode", ctypes.c_uint32), ("flags", ctypes.c_uint32),
                ("arg_count", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("arg_kinds", ctypes.c_uint32 * 4),
                ("args", (ctypes.c_double * 3) * 4),
                ("axis_origin", ctypes.c_double * 3),
                ("axis_dir", ctypes.c_double * 3)]


LineState = collections.namedtuple(
    "LineState", "step_index pending_option mode both_sides args axis")


class _BevelState(ctypes.Structure):
    _fields_ = [(n, ctypes.c_uint32) for n in (
        "version", "size", "phase", "pick", "pending_option", "flags", "continuity",
        "direction", "edge_count", "reserved")] + [
        (n, ctypes.c_double) for n in ("next_size", "angle_tolerance", "gap_tolerance")] + [
        ("edges", ctypes.POINTER(ctypes.c_double * 3)), ("edges_capacity", ctypes.c_size_t)]

class _LoftState(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("step", ctypes.c_uint32), ("pending_option", ctypes.c_uint32),
                ("flags", ctypes.c_uint32), ("style", ctypes.c_uint32),
                ("name_count", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("start", ctypes.c_double * 3),
                ("names", _Bytes), ("names_capacity", ctypes.c_size_t), ("names_len", ctypes.c_size_t)]


LoftState = collections.namedtuple("LoftState", "step pending_option style closed point start names")


class _CurvatureTarget(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("target_kind", ctypes.c_uint32), ("flags", ctypes.c_uint32),
                ("order_u", ctypes.c_uint32), ("order_v", ctypes.c_uint32),
                ("reserved", ctypes.c_uint32),
                ("knots_u", ctypes.POINTER(ctypes.c_double)), ("knots_u_len", ctypes.c_size_t),
                ("knots_v", ctypes.POINTER(ctypes.c_double)), ("knots_v_len", ctypes.c_size_t),
                ("cvs", ctypes.POINTER(ctypes.c_double)), ("cvs_len", ctypes.c_size_t)]


class _Claim(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("effect", ctypes.c_uint64),
                ("document_revision", ctypes.c_uint64), ("effect_kind", ctypes.c_uint32),
                ("reserved", ctypes.c_uint32), ("effect_revision", ctypes.c_uint64),
                ("point", ctypes.c_double * 3)]


class _Context(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("origin", ctypes.c_double * 3), ("xaxis", ctypes.c_double * 3),
                ("yaxis", ctypes.c_double * 3), ("zaxis", ctypes.c_double * 3),
                ("model_unit", _Bytes), ("model_unit_len", ctypes.c_size_t),
                ("selection", ctypes.c_void_p), ("selection_len", ctypes.c_size_t)]


class _Config(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("command", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("document_revision", ctypes.c_uint64), ("context", ctypes.POINTER(_Context))]


class _Result(ctypes.Structure):
    _fields_ = [("status", ctypes.c_int32), ("session", _Session)]


class _Input(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("document_revision", ctypes.c_uint64),
                ("kind", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("point", ctypes.c_double * 3), ("text", _Bytes), ("text_len", ctypes.c_size_t),
                ("context", ctypes.POINTER(_Context))]


class _CurveInput(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("document_revision", ctypes.c_uint64)] + [
        (n, ctypes.c_uint32) for n in ("kind", "flags", "degree", "rational")] + [
        ("name", _Bytes), ("name_len", ctypes.c_size_t),
        ("knots", ctypes.POINTER(ctypes.c_double)), ("knot_count", ctypes.c_size_t),
        ("cvs", ctypes.POINTER(ctypes.c_double)), ("cv_count", ctypes.c_size_t),
        ("context", ctypes.POINTER(_Context))]


class _Outcome(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("effect", ctypes.c_uint64),
                ("document_revision", ctypes.c_uint64), ("outcome", ctypes.c_uint32),
                ("reserved", ctypes.c_uint32), ("text", _Bytes), ("text_len", ctypes.c_size_t)]


class _Reply(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("document_revision", ctypes.c_uint64),
                ("transition", ctypes.c_uint32), ("effect_kind", ctypes.c_uint32),
                ("flags", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("effect", ctypes.c_uint64), ("effect_revision", ctypes.c_uint64),
                ("point", ctypes.c_double * 3),
                ("prompt", _Bytes), ("prompt_capacity", ctypes.c_size_t), ("prompt_len", ctypes.c_size_t),
                ("message", _Bytes), ("message_capacity", ctypes.c_size_t), ("message_len", ctypes.c_size_t)]


class CommandError(RuntimeError):
    """A native status other than OK; never converted into a command result."""


class Unsupported(CommandError):
    """NC_UNSUPPORTED: a valid input the native command leaves to the host; nothing changed."""


_library = None


def _lib():
    global _library
    if _library is None:
        lib = native_document_session.load_library()
        try:
            lib.nc_abi_version.restype = ctypes.c_uint32
            if lib.nc_abi_version() != ABI:
                raise CommandError("command-session ABI must be 1")
            lib.nc_session_create.argtypes = [ctypes.POINTER(_Config), ctypes.POINTER(_Reply)]
            lib.nc_session_create.restype = _Result
            for name, record in (("nc_session_feed", _Input), ("nc_session_resolve", _Outcome),
                                 ("nc_session_feed_curve", _CurveInput)):
                fn = getattr(lib, name)
                fn.argtypes = [_Session, ctypes.POINTER(record), ctypes.POINTER(_Reply)]
                fn.restype = ctypes.c_int32
            lib.nc_session_effect_names.argtypes = [_Session, ctypes.POINTER(_Names)]
            lib.nc_session_effect_names.restype = ctypes.c_int32
            lib.nc_session_effect_points.argtypes = [_Session, ctypes.POINTER(_Points)]
            lib.nc_session_effect_points.restype = ctypes.c_int32
            lib.nc_session_polygon_state.argtypes = [_Session, ctypes.POINTER(_PolygonState)]
            lib.nc_session_polygon_state.restype = ctypes.c_int32
            lib.nc_session_line_state.argtypes = [_Session, ctypes.POINTER(_LineState)]
            lib.nc_session_line_state.restype = ctypes.c_int32
            for name, record in (("nc_session_bevel_state", _BevelState), ("nc_session_claim", _Claim)):
                getattr(lib, name).argtypes = [_Session, ctypes.POINTER(record)]
                getattr(lib, name).restype = ctypes.c_int32
            lib.nc_session_set_cylinder_sticky.argtypes = [_Session, ctypes.c_double, ctypes.c_double]
            lib.nc_session_set_cylinder_sticky.restype = ctypes.c_int32
            lib.nc_session_set_document_tolerance.argtypes = [_Session, ctypes.c_double]
            lib.nc_session_set_document_tolerance.restype = ctypes.c_int32
            lib.nc_session_set_preview_cursor.argtypes = [_Session] + [ctypes.c_double] * 3
            lib.nc_session_set_preview_cursor.restype = ctypes.c_int32
            lib.nc_session_effect_curve.argtypes = [_Session, ctypes.POINTER(_EffectCurve)]
            lib.nc_session_effect_curve.restype = ctypes.c_int32
            lib.nc_session_preview_points.argtypes = [_Session, ctypes.POINTER(_Points)]
            lib.nc_session_array_linear_preview.argtypes = [
                _Session, ctypes.POINTER(ctypes.c_double * 3),
                ctypes.POINTER(ctypes.c_double * 3), ctypes.c_size_t,
                ctypes.POINTER(ctypes.c_size_t)]
            lib.nc_session_array_linear_preview.restype = ctypes.c_int32
            lib.nc_session_preview_points.restype = ctypes.c_int32
            lib.nc_session_transform_preview.argtypes = [
                _Session, ctypes.POINTER(ctypes.c_double * 3),
                ctypes.POINTER((ctypes.c_double * 3) * 4), ctypes.POINTER(ctypes.c_uint32)]
            lib.nc_session_transform_preview.restype = ctypes.c_int32
            lib.nc_session_rectangle_state.argtypes = [_Session, ctypes.POINTER(_RectangleState)]
            lib.nc_session_rectangle_state.restype = ctypes.c_int32
            for name, record in (("nc_session_extrude_state", _ExtrudeState),
                                 ("nc_session_loft_state", _LoftState),
                                 ("nc_session_pipe_state", _PipeState),
                                 ("nc_session_revolve_state", _RevolveState),
                                 ("nc_session_array_state", _ArrayState),
                                 ("nc_session_array_polar_state", _ArrayPolarState),
                                 ("nc_session_array_linear_state", _ArrayLinearState),
                                 ("nc_session_divide_state", _DivideState),
                                 ("nc_session_crv_deviation_state", _CrvDeviationState),
                                 ("nc_session_claim", _Claim)):
                fn = getattr(lib, name)
                fn.argtypes, fn.restype = [_Session, ctypes.POINTER(record)], ctypes.c_int32
            lib.nc_session_destroy.argtypes = [_Session]
            lib.nc_session_destroy.restype = ctypes.c_int32
        except AttributeError as exc:
            raise CommandError("application core lacks the command-session exports") from exc
        _library = lib
    return _library


def _buffer(text):
    data = text.encode("utf-8")
    return (ctypes.c_uint8 * max(len(data), 1)).from_buffer_copy(data or b"\0"), len(data)


def _context(cplane, unit, selection=()):
    """The host facts for one call; `selection` is the selected objects' names."""
    unit_buffer, unit_len = _buffer(unit)
    names = [_buffer(name) for name in selection]
    texts = (_Text * len(names))(*[_Text(ctypes.cast(b, _Bytes), n) for b, n in names]) if names else None
    record = _Context(ABI, ctypes.sizeof(_Context), tuple(cplane.origin), tuple(cplane.xaxis),
                      tuple(cplane.yaxis), tuple(cplane.zaxis),
                      ctypes.cast(unit_buffer, _Bytes), unit_len,
                      ctypes.cast(texts, ctypes.c_void_p) if names else None, len(names))
    return record, (unit_buffer, names, texts)


class Reply:
    __slots__ = ("request", "revision", "transition", "effect", "effect_kind",
                 "effect_revision", "point", "prompt", "message", "clear_selection")


def _call(fn, record_type, *args, again=None, **init):
    """`fn(*args, &record)` -> `(status, record, texts)`. Every `<n>`/`<n>_capacity`/
    `<n>_len` output text gets a buffer; NC_CAPACITY retries once with the reported sizes,
    through `again(&record)` when repeating `fn` would not be idempotent."""
    names = [n[:-9] for n, _t in record_type._fields_ if n.endswith("_capacity")]
    sizes = [256] * len(names)
    for _attempt in range(2):
        buffers = [(ctypes.c_uint8 * size)() for size in sizes]
        record = record_type(version=ABI, size=ctypes.sizeof(record_type), **init)
        for name, buffer, size in zip(names, buffers, sizes):
            setattr(record, name, ctypes.cast(buffer, _Bytes))
            setattr(record, name + "_capacity", size)
        status = fn(*args, ctypes.byref(record))
        if status != CAPACITY:
            return status, record, [bytes(b[:getattr(record, n + "_len")]).decode("utf-8")
                                    for n, b in zip(names, buffers)]
        sizes = [max(getattr(record, n + "_len"), 1) for n in names]
        fn, args = (again, ()) if again else (fn, args)
    raise CommandError("native reply exceeded its reported size")


def _reply(status, out, texts, what):
    if status:
        kind = Unsupported if status == UNSUPPORTED else CommandError
        raise kind(f"{what} failed ({status})")
    reply = Reply()
    reply.request, reply.revision = out.request, out.document_revision
    reply.transition, reply.effect, reply.effect_kind = out.transition, out.effect, out.effect_kind
    reply.effect_revision, reply.point = out.effect_revision, tuple(out.point)
    reply.prompt, reply.message = texts[0], texts[1] or None
    reply.clear_selection = bool(out.flags & REPLY_CLEAR_SELECTION)
    return reply


class Session:
    """One native command session; destroyed when the command object goes away."""

    def __init__(self, command, revision, cplane, unit, selection=()):
        lib = _lib()
        context, _keep = _context(cplane, unit, selection)
        config = _Config(ABI, ctypes.sizeof(_Config), command, 0, revision, ctypes.pointer(context))
        result = None

        def create(out):
            nonlocal result
            result = lib.nc_session_create(ctypes.byref(config), out)
            return result.status

        self.first = _reply(*_call(create, _Reply), "nc_session_create")
        self._handle = _Session(result.session.slot, result.session.generation)
        self._request = 0
        self._finalizer = weakref.finalize(self, lib.nc_session_destroy, self._handle)

    def feed(self, kind, text, revision, cplane, unit, selection=(), point=(0.0, 0.0, 0.0)):
        """One input; `point` is the WORLD point of an INPUT_POINT (a pick or host default)."""
        self._request += 1
        context, _keep = _context(cplane, unit, selection)
        data, length = _buffer(text)
        record = _Input(ABI, ctypes.sizeof(_Input), self._request, revision, kind, 0,
                        tuple(float(v) for v in point),
                        ctypes.cast(data, _Bytes) if length else None, length, ctypes.pointer(context))
        return _reply(*_call(_lib().nc_session_feed, _Reply, self._handle, ctypes.byref(record)),
                      "nc_session_feed")

    def feed_curve(self, name, revision, nurbs=None, flags=0):
        """One named curve's exact NURBS data: `nurbs` is `nurbs_data.arrays(curve)`, or None
        with `flags` CURVE_NOT_A_CURVE / CURVE_NO_NURBS. A malformed record is refused by name."""
        self._request += 1
        data, length = _buffer(name)
        order, rational, knots, cvs = nurbs if nurbs is not None else (1, False, (), ())
        knots = (ctypes.c_double * max(len(knots), 1))(*knots)
        cvs = (ctypes.c_double * max(len(cvs), 1))(*cvs)
        count = len(cvs) // 4 if nurbs is not None else 0
        record = _CurveInput(ABI, ctypes.sizeof(_CurveInput), self._request, revision,
                             INPUT_NURBS_CURVE, flags, order - 1, int(bool(rational)),
                             ctypes.cast(data, _Bytes), length,
                             knots if nurbs is not None else None,
                             len(knots) if nurbs is not None else 0,
                             cvs if nurbs is not None else None, count, None)
        status, out, texts = _call(_lib().nc_session_feed_curve, _Reply, self._handle,
                                   ctypes.byref(record))
        if status == MALFORMED and texts[1]:
            raise CommandError(texts[1])
        return _reply(status, out, texts, "nc_session_feed_curve")

    def divide_state(self):
        """Read-only Divide session state: role, option flags and the curves to feed."""
        status, record, (text,) = _call(_lib().nc_session_divide_state, _DivideState,
                                        self._handle)
        if status:
            raise CommandError(f"nc_session_divide_state failed ({status})")
        return DivideState(record.step_index, record.step_count, record.role, record.flags,
                           record.curve_count, record.value,
                           tuple(text.split("\0")) if record.name_count else ())

    def crv_deviation_state(self):
        """Read-only CrvDeviation session state and overlap interval markers (#977)."""
        names_size, iv_size = 256, 8
        for _attempt in range(2):
            names = (ctypes.c_uint8 * names_size)()
            intervals = (_CrvDeviationInterval * iv_size)()
            record = _CrvDeviationState(
                version=ABI, size=ctypes.sizeof(_CrvDeviationState),
                names=ctypes.cast(names, _Bytes), names_capacity=names_size,
                intervals=ctypes.cast(intervals, ctypes.POINTER(_CrvDeviationInterval)),
                intervals_capacity=iv_size)
            status = _lib().nc_session_crv_deviation_state(self._handle, ctypes.byref(record))
            if status != CAPACITY:
                break
            names_size = max(record.names_len, 1)
            iv_size = max(record.interval_count, 1)
        if status:
            raise CommandError(f"nc_session_crv_deviation_state failed ({status})")
        text = bytes(names[:record.names_len]).decode("utf-8")
        rows = tuple(
            CrvDeviationInterval(
                float(row.u_start), float(row.u_end),
                float(row.min_distance), float(row.max_distance),
                tuple(row.start_a), tuple(row.start_b),
                tuple(row.end_a), tuple(row.end_b),
                tuple(row.min_a), tuple(row.min_b),
                tuple(row.max_a), tuple(row.max_b),
                float(row.min_u), float(row.min_v),
                float(row.max_u), float(row.max_v))
            for row in intervals[:record.interval_count])
        return CrvDeviationState(
            record.step_index, record.step_count, record.role, record.flags,
            record.curve_count, float(record.min_distance), float(record.max_distance),
            tuple(text.split("\0")) if record.name_count else (), rows)

    def resolve(self, effect, outcome, revision, text=""):
        # Native text is bounded and NUL-free; keep a valid UTF-8 prefix of the reason.
        text = (text or "").replace("\0", "\\0").encode("utf-8")[:_TEXT].decode("utf-8", "ignore")
        data, length = _buffer(text)
        record = _Outcome(ABI, ctypes.sizeof(_Outcome), effect.request, effect.effect, revision,
                          outcome, 0, ctypes.cast(data, _Bytes) if length else None, length)
        return _reply(*_call(_lib().nc_session_resolve, _Reply, self._handle, ctypes.byref(record)),
                      "nc_session_resolve")

    def effect_names(self, effect):
        """The object names a DELETE_OBJECTS effect carries (read-only, #234)."""
        status, record, (names,) = _call(_lib().nc_session_effect_names, _Names, self._handle,
                                         request=effect.request, effect=effect.effect)
        if status:
            raise CommandError(f"nc_session_effect_names failed ({status})")
        return names.split("\0") if record.count else []

    def effect_points(self, effect):
        """The points an effect carries: COPY_OBJECTS's copy vectors, for instance (#224)."""
        return self._read_points(_lib().nc_session_effect_points, effect.request, effect.effect,
                                 "nc_session_effect_points")

    def set_document_tolerance(self, tolerance):
        """The document's absolute tolerance, for a session that measures with it (Extend)."""
        status = _lib().nc_session_set_document_tolerance(self._handle, float(tolerance))
        if status:
            raise CommandError(f"nc_session_set_document_tolerance failed ({status})")

    def effect_curves(self, effect):
        """The exact curves of a pending effect, in order: `EffectCurve` with the class hint,
        the join, the group, and the homogeneous data (none for OUT_CURVE_SOURCE)."""
        fn = _lib().nc_session_effect_curve

        def read(index, knots=0, cvs=0):
            kb = (ctypes.c_double * max(knots, 1))()
            cb = (ctypes.c_double * max(4 * cvs, 1))()
            record = _EffectCurve(version=ABI, size=ctypes.sizeof(_EffectCurve),
                                  request=effect.request, effect=effect.effect, index=index,
                                  knots=ctypes.cast(kb, ctypes.POINTER(ctypes.c_double)),
                                  knot_capacity=knots,
                                  cvs=ctypes.cast(cb, ctypes.POINTER(ctypes.c_double)),
                                  cv_capacity=cvs)
            status = fn(self._handle, ctypes.byref(record))
            return status, record, kb, cb

        status, record, _kb, _cb = read(0xFFFFFFFF)
        if status:
            raise CommandError(f"nc_session_effect_curve failed ({status})")
        out = []
        for index in range(record.count):
            status, r, _kb, _cb = read(index)
            if status == CAPACITY:
                status, r, kb, cb = read(index, r.knot_count, r.cv_count)
            else:
                kb, cb = _kb, _cb
            if status:
                raise CommandError(f"nc_session_effect_curve failed ({status})")
            out.append(EffectCurve(r.kind, r.join, r.group, r.flags, r.degree, bool(r.rational),
                                   tuple(kb[:r.knot_count]), tuple(cb[:4 * r.cv_count])))
        return out

    def preview_curves(self, cursor):
        """The exact live preview curves for the WORLD cursor (display only)."""
        status = _lib().nc_session_set_preview_cursor(self._handle, *map(float, cursor))
        if status:
            raise CommandError(f"nc_session_set_preview_cursor failed ({status})")
        return self.effect_curves(_PREVIEW)

    def preview_points(self):
        """The world points collected so far in this session (read-only, for host preview, #322)."""
        return self._read_points(_lib().nc_session_preview_points, 0, 0,
                                 "nc_session_preview_points")

    def transform_preview(self, cursor):
        """The transform family's live-preview matrix for the WORLD cursor: four COLUMNS
        (as TRANSFORM_OBJECTS), or None when this step previews nothing."""
        point, out, present = (ctypes.c_double * 3)(*cursor), ((ctypes.c_double * 3) * 4)(), ctypes.c_uint32(0)
        status = _lib().nc_session_transform_preview(self._handle, ctypes.byref(point), ctypes.byref(out),
                                                     ctypes.byref(present))
        if status:
            raise CommandError(f"nc_session_transform_preview failed ({status})")
        return tuple(tuple(c) for c in out) if present.value else None

    def _read_points(self, fn, request, effect, label):
        capacity = 16
        for _attempt in range(2):
            buffer = ((ctypes.c_double * 3) * max(capacity, 1))()
            record = _Points(ABI, ctypes.sizeof(_Points), request, effect, 0, 0,
                             ctypes.cast(buffer, ctypes.POINTER(ctypes.c_double * 3)), capacity)
            status = fn(self._handle, ctypes.byref(record))
            if status == CAPACITY:
                capacity = record.count
                continue
            if status:
                raise CommandError(f"{label} failed ({status})")
            return [tuple(buffer[i]) for i in range(record.count)]
        raise CommandError(f"{label} exceeded its reported size")

    def polygon_state(self):
        """Read-only snapshot of live Polygon session state for host preview/UI glue (#321)."""
        record = _PolygonState(version=ABI, size=ctypes.sizeof(_PolygonState))
        status = _lib().nc_session_polygon_state(self._handle, ctypes.byref(record))
        if status:
            raise CommandError(f"nc_session_polygon_state failed ({status})")
        flags = record.flags
        return PolygonState(
            record.step_index, int(record.pending_option), record.num_sides,
            bool(flags & POLYGON_FLAG_INSCRIBED), bool(flags & POLYGON_FLAG_EDGE),
            bool(flags & POLYGON_FLAG_STAR), bool(flags & POLYGON_FLAG_FLIP),
            [tuple(record.points[i]) for i in range(record.point_count)])

    def line_state(self):
        """Read-only snapshot of live Line session state for host preview/axis glue (#219)."""
        record = _LineState(version=ABI, size=ctypes.sizeof(_LineState))
        status = _lib().nc_session_line_state(self._handle, ctypes.byref(record))
        if status:
            raise CommandError(f"nc_session_line_state failed ({status})")
        args = []
        for i in range(record.arg_count):
            kind = record.arg_kinds[i]
            if kind == LINE_ARG_POINT:
                args.append(tuple(record.args[i]))
            elif kind == LINE_ARG_NUMBER:
                args.append(float(record.args[i][0]))
        flags = record.flags
        axis = ((tuple(record.axis_origin), tuple(record.axis_dir))
                if (flags & LINE_FLAG_HAS_AXIS) else None)
        return LineState(
            record.step_index, int(record.pending_option), int(record.mode),
            bool(flags & LINE_FLAG_BOTH_SIDES), args, axis)

    def bevel_state(self):
        """Read-only FilletEdge/ChamferEdge state (#232); `edges` are `(id, r0, r1)` in pick order."""
        capacity = 16
        for _attempt in range(2):
            rows = ((ctypes.c_double * 3) * capacity)()
            record = _BevelState(version=ABI, size=ctypes.sizeof(_BevelState),
                                 edges=ctypes.cast(rows, ctypes.POINTER(ctypes.c_double * 3)),
                                 edges_capacity=capacity)
            status = _lib().nc_session_bevel_state(self._handle, ctypes.byref(record))
            if status != CAPACITY:
                break
            capacity = record.edge_count
        if status:
            raise CommandError(f"nc_session_bevel_state failed ({status})")
        show, preview, trim, auto, editing, chain, angle, gap = (
            bool(record.flags >> bit & 1) for bit in range(8))
        return BevelState(
            bool(record.phase), record.pick, int(record.pending_option), show, preview, trim, auto,
            editing, chain, ("Position", "Tangency", "Curvature")[record.continuity],
            ("Forward", "Backward", "Both")[record.direction], record.next_size,
            record.angle_tolerance if angle else None, record.gap_tolerance if gap else None,
            tuple((int(row[0]), row[1], row[2]) for row in rows[:record.edge_count]))

    def claim(self, effect, revision):
        """Claim a pending effect before touching the document; a repeat or stale claim raises."""
        record = _Claim(ABI, ctypes.sizeof(_Claim), effect.request, effect.effect, revision)
        status = _lib().nc_session_claim(self._handle, ctypes.byref(record))
        if status:
            raise CommandError(f"nc_session_claim failed ({status})")

    def set_cylinder_sticky(self, radius, height):
        """Pass the host's sticky `(radius, height)` defaults into a Cylinder session (#488)."""
        status = _lib().nc_session_set_cylinder_sticky(self._handle, float(radius), float(height))
        if status:
            kind = Unsupported if status == UNSUPPORTED else CommandError
            raise kind(f"nc_session_set_cylinder_sticky failed ({status})")

    def executor_args(self, effect):
        """`(slot, generation, request, effect)` for a native executor's claim (#234)."""
        return (self._handle.slot, self._handle.generation, effect.request, effect.effect)

    def rectangle_state(self):
        """Read-only active Rectangle session state for host preview and UI (#320)."""
        record = _RectangleState(version=ABI, size=ctypes.sizeof(_RectangleState))
        status = _lib().nc_session_rectangle_state(self._handle, ctypes.byref(record))
        if status:
            raise CommandError(f"nc_session_rectangle_state failed ({status})")
        return RectangleState(record.mode, record.step, record.flags, float(record.scalar),
                              [tuple(record.points[i]) for i in range(record.point_count)],
                              record.step_index,
                              tuple(record.steps[i] for i in range(min(record.step_count, 8))))

    def claim(self, effect, revision):
        """Claim a pending effect before touching the document; a repeat or stale claim raises."""
        record = _Claim(ABI, ctypes.sizeof(_Claim), effect.request, effect.effect, revision)
        status = _lib().nc_session_claim(self._handle, ctypes.byref(record))
        if status:
            raise CommandError(f"nc_session_claim failed ({status})")

    def extrude_state(self):
        """Read-only ExtrudeCrv session state for the host's prompt, preview and picks (#229)."""
        names_size, points_size = 256, 8
        for _attempt in range(2):
            names = (ctypes.c_uint8 * names_size)()
            points = ((ctypes.c_double * 3) * points_size)()
            record = _ExtrudeState(
                version=ABI, size=ctypes.sizeof(_ExtrudeState),
                names=ctypes.cast(names, _Bytes), names_capacity=names_size,
                points=ctypes.cast(points, ctypes.POINTER(ctypes.c_double * 3)),
                points_capacity=points_size)
            status = _lib().nc_session_extrude_state(self._handle, ctypes.byref(record))
            if status != CAPACITY:
                break
            names_size, points_size = max(record.names_len, 1), max(record.point_count, 1)
        if status:
            raise CommandError(f"nc_session_extrude_state failed ({status})")
        text = bytes(names[:record.names_len]).decode("utf-8")
        return ExtrudeState(
            record.step_index, record.step_count, record.pending_option, record.flags,
            record.direction_index, record.base_index, record.default_distance,
            tuple(text.split("\0")) if record.name_count else (),
            tuple(tuple(points[i]) for i in range(record.point_count)))

    def pipe_state(self):
        """Read-only Pipe session state for the host's prompt, preview and Esc (#231)."""
        size = 256
        for _attempt in range(2):
            names = (ctypes.c_uint8 * size)()
            record = _PipeState(version=ABI, size=ctypes.sizeof(_PipeState),
                                names=ctypes.cast(names, _Bytes), names_capacity=size)
            status = _lib().nc_session_pipe_state(self._handle, ctypes.byref(record))
            if status != CAPACITY:
                break
            size = max(record.names_len, 1)
        if status:
            raise CommandError(f"nc_session_pipe_state failed ({status})")
        text = bytes(names[:record.names_len]).decode("utf-8")
        return PipeState(
            record.role, record.step_index, record.step_count, record.pending_option,
            record.flags, PIPE_CAPS[record.cap], PIPE_BLENDS[record.blend], record.station_count,
            float(record.start_radius), float(record.end_radius),
            tuple(text.split("\0")) if record.name_count else ())

    def array_state(self):
        """Read-only Array session state for the prompt mirror and preview (#006)."""
        size = 256
        for _attempt in range(2):
            names = (ctypes.c_uint8 * size)()
            record = _ArrayState(version=ABI, size=ctypes.sizeof(_ArrayState),
                                 names=ctypes.cast(names, _Bytes), names_capacity=size)
            status = _lib().nc_session_array_state(self._handle, ctypes.byref(record))
            if status != CAPACITY:
                break
            size = max(record.names_len, 1)
        if status:
            raise CommandError(f"nc_session_array_state failed ({status})")
        text = bytes(names[:record.names_len]).decode("utf-8")
        return ArrayState(
            record.role, record.step_index, record.step_count, record.flags,
            tuple(record.counts), tuple(record.spacings), tuple(record.corner),
            tuple(text.split("\0")) if record.name_count else ())

    def array_linear_state(self):
        """Read-only ArrayLinear session state for the prompt mirror and preview."""
        size = 256
        for _attempt in range(2):
            names = (ctypes.c_uint8 * size)()
            record = _ArrayLinearState(version=ABI, size=ctypes.sizeof(_ArrayLinearState),
                                       names=ctypes.cast(names, _Bytes), names_capacity=size)
            status = _lib().nc_session_array_linear_state(self._handle, ctypes.byref(record))
            if status != CAPACITY:
                break
            size = max(record.names_len, 1)
        if status:
            raise CommandError(f"nc_session_array_linear_state failed ({status})")
        text = bytes(names[:record.names_len]).decode("utf-8")
        return ArrayLinearState(
            record.step_index, record.step_count, record.flags, record.count,
            tuple(record.first), tuple(text.split("\0")) if record.name_count else ())

    def array_linear_preview(self, cursor):
        """The copy offsets command_core previews for the WORLD cursor (empty when none)."""
        point, count = (ctypes.c_double * 3)(*cursor), ctypes.c_size_t(0)
        fn = _lib().nc_session_array_linear_preview
        status = fn(self._handle, ctypes.byref(point), None, 0, ctypes.byref(count))
        if status == CAPACITY:
            out = ((ctypes.c_double * 3) * count.value)()
            status = fn(self._handle, ctypes.byref(point), out, count.value, ctypes.byref(count))
            if not status:
                return [tuple(v) for v in out[:count.value]]
        if status:
            raise CommandError(f"nc_session_array_linear_preview failed ({status})")
        return []

    def array_polar_state(self):
        """Read-only ArrayPolar session state for the prompt mirror and preview (#705)."""
        size = 256
        for _attempt in range(2):
            names = (ctypes.c_uint8 * size)()
            record = _ArrayPolarState(version=ABI, size=ctypes.sizeof(_ArrayPolarState),
                                      names=ctypes.cast(names, _Bytes), names_capacity=size)
            status = _lib().nc_session_array_polar_state(self._handle, ctypes.byref(record))
            if status != CAPACITY:
                break
            size = max(record.names_len, 1)
        if status:
            raise CommandError(f"nc_session_array_polar_state failed ({status})")
        text = bytes(names[:record.names_len]).decode("utf-8")
        return ArrayPolarState(
            record.step_index, record.step_count, record.flags, record.count,
            tuple(record.center), record.fill, tuple(text.split("\0")) if record.name_count else ())

    def revolve_state(self):
        """Read-only Revolve session state for the host's angle query and preview (#52)."""
        size = 256
        for _attempt in range(2):
            names = (ctypes.c_uint8 * size)()
            record = _RevolveState(version=ABI, size=ctypes.sizeof(_RevolveState),
                                   names=ctypes.cast(names, _Bytes), names_capacity=size)
            status = _lib().nc_session_revolve_state(self._handle, ctypes.byref(record))
            if status != CAPACITY:
                break
            size = max(record.names_len, 1)
        if status:
            raise CommandError(f"nc_session_revolve_state failed ({status})")
        text = bytes(names[:record.names_len]).decode("utf-8")
        return RevolveState(
            record.step_index, record.step_count, record.pending_option, record.flags,
            tuple(record.axis_start), tuple(record.axis_end), float(record.start_angle),
            tuple(text.split("\0")) if record.name_count else ())

    def loft_state(self):
        """Read-only Loft session state for the host's prompt, options and picks (#230)."""
        size = 256
        for _attempt in range(2):
            names = (ctypes.c_uint8 * size)()
            record = _LoftState(version=ABI, size=ctypes.sizeof(_LoftState),
                                names=ctypes.cast(names, _Bytes), names_capacity=size)
            status = _lib().nc_session_loft_state(self._handle, ctypes.byref(record))
            if status != CAPACITY:
                break
            size = record.names_len
        if status:
            raise CommandError(f"nc_session_loft_state failed ({status})")
        text = bytes(names[:record.names_len]).decode("utf-8")
        return LoftState(record.step, record.pending_option, LOFT_STYLES[record.style],
                         bool(record.flags & 1), bool(record.flags & 2),
                         tuple(record.start) if record.flags & 4 else None,
                         tuple(text.split("\0")) if record.name_count else ())

    def _set_curvature_target(self, kind, flags, order_u, order_v, knots_u, knots_v, cvs):
        lib = _lib()
        fn = getattr(lib, "nc_session_set_curvature_target", None)
        if fn is None:
            raise CommandError("application core lacks nc_session_set_curvature_target")
        fn.argtypes = [_Session, ctypes.POINTER(_CurvatureTarget)]
        fn.restype = ctypes.c_int32
        ku = (ctypes.c_double * len(knots_u)).from_buffer_copy(knots_u)
        kv = (ctypes.c_double * len(knots_v)).from_buffer_copy(knots_v) if knots_v is not None else None
        cv_arr = (ctypes.c_double * len(cvs)).from_buffer_copy(cvs)
        record = _CurvatureTarget(
            ABI, ctypes.sizeof(_CurvatureTarget), kind, int(flags),
            int(order_u), int(order_v), 0,
            ku, len(knots_u),
            kv if kv is not None else None, len(knots_v) if kv is not None else 0,
            cv_arr, len(cvs),
        )
        status = fn(self._handle, ctypes.byref(record))
        if status:
            kind_err = Unsupported if status == UNSUPPORTED else CommandError
            raise kind_err(f"nc_session_set_curvature_target failed ({status})")

    def set_curvature_curve(self, order, knots, cvs, rational, closed=False):
        """Attach an exact NURBS curve to an active Curvature session (#978)."""
        flags = (CURVATURE_FLAG_RATIONAL if rational else 0) | (CURVATURE_FLAG_CLOSED_U if closed else 0)
        self._set_curvature_target(CURVATURE_TARGET_CURVE, flags, order, 0, knots, None, cvs)

    def set_curvature_surface(self, order_u, order_v, knots_u, knots_v, cvs, rational,
                              closed_u=False, closed_v=False):
        """Attach an exact NURBS surface to an active Curvature session (#978)."""
        flags = ((CURVATURE_FLAG_RATIONAL if rational else 0)
                 | (CURVATURE_FLAG_CLOSED_U if closed_u else 0)
                 | (CURVATURE_FLAG_CLOSED_V if closed_v else 0))
        self._set_curvature_target(CURVATURE_TARGET_SURFACE, flags, order_u, order_v, knots_u, knots_v, cvs)

    def close(self):
        self._finalizer()


def library_path():
    """The loaded application-core path, so a native executor binds the SAME copy."""
    return _lib()._name



# Command catalog (#204) and controller (#206). Why Python: `commands.COMMANDS` and
# the command objects are still Python, so the host reports what loaded, reads
# resolution back and performs the controller's actions; Rust decides everything.
EXECUTOR_NATIVE, EXECUTOR_HOST, EXECUTOR_UNAVAILABLE, NOT_FOUND = 1, 2, 3, 12
#: Late command modules; NC_PROVIDER_* id = position + 1.
PROVIDERS = ("import_commands", "solid_commands", "surface_commands", "file_commands",
             "print_commands", "export_commands", "display_commands", "layer_commands")
LINE, START, STOP = 1, 2, 3  # NC_REQUEST_*
ACK, STEP, BAD_INPUT, ERROR, OPENED, NOT_OPENED, DIALOG_FAILED, GATE, RAISED = range(1, 10)
LOG, REPEAT, DIALOG, CREATE, BEGIN, FEED, ASK_GATE, CLEAR, RESTORE, FINISHED = range(1, 11)
CatalogEntry = collections.namedtuple("CatalogEntry", "key name executor command reason")
CatalogAlias = collections.namedtuple("CatalogAlias", "implemented prefix options message")
Action = collections.namedtuple("Action", "kind text key nested")
_U32, _SIZE = ctypes.c_uint32, ctypes.c_size_t


def _record(name, ints, texts=(), inputs=()):
    """A versioned record: u32 fields, then output texts, then input texts."""
    fields = [(n, _U32) for n in ("version", "size") + ints]
    fields += [(f"{n}{s}", t) for n in texts for s, t in (("", _Bytes), ("_capacity", _SIZE), ("_len", _SIZE))]
    fields += [(f"{n}{s}", t) for n in inputs for s, t in (("", ctypes.c_void_p), ("_len", _SIZE))]
    return type(name, (ctypes.Structure,), {"_fields_": fields})


_CatalogConfig = type("_CatalogConfig", (ctypes.Structure,), {"_fields_": [
    (n, _U32) for n in ("version", "size", "document_adapter", "provider_count")] + [
    ("providers", ctypes.c_uint8 * len(PROVIDERS))]})
_CatalogEntry = _record("_CatalogEntry", ("index", "executor", "command", "provider"), ("key", "name", "reason"))
_CatalogAlias = _record("_CatalogAlias", ("implemented", "prefix"), ("options", "message"))
_Request = _record("_Request", ("kind", "active", "has_rest", "reserved"), (), ("text", "rest"))
_Report = _record("_Report", ("kind", "done", "gate", "reserved"), (), ("text",))
_Action = _record("_Action", ("kind", "executor", "nested", "reserved"), ("text", "key"))


def _text(text):
    """`(pointer, length)` of a str's UTF-8; None for text UTF-8 cannot carry."""
    try:
        data, length = _buffer(text or "")
    except UnicodeEncodeError:
        return None
    return ctypes.cast(data, ctypes.c_void_p), _SIZE(length)


def _native(name, record_type, *args, **init):
    status, record, texts = _call(getattr(_lib(), name), record_type, *args, **init)
    if status not in (0, NOT_FOUND):
        raise CommandError(f"{name} failed ({status})")
    return (record, texts) if status == 0 else None


def _entry(found):
    record, (key, name, reason) = found or (None, (None,) * 3)
    return found and CatalogEntry(key, name, record.executor, record.command, reason)


def configure_catalog(document_adapter, loaded):
    """Adapter state and the late modules that loaded, in the order they registered."""
    ids = [PROVIDERS.index(name) + 1 for name in loaded]
    record = _CatalogConfig(ABI, ctypes.sizeof(_CatalogConfig), int(bool(document_adapter)), len(ids),
                            (ctypes.c_uint8 * len(PROVIDERS))(*ids))
    status = _lib().nc_catalog_configure(ctypes.byref(record))
    if status:
        raise CommandError(f"nc_catalog_configure failed ({status})")


def catalog_listing():
    """Every catalog entry, in registry order."""
    _lib().nc_catalog_count.restype = _U32
    return [_entry(_native("nc_catalog_entry", _CatalogEntry, _U32(i))) for i in range(_lib().nc_catalog_count())]


def catalog_resolve(name):
    """The entry a typed name runs (unavailable ones included), or None."""
    typed = _text(name)
    return typed and _entry(_native("nc_catalog_resolve", _CatalogEntry, *typed))


def catalog_alias(name):
    """The default alias a typed name names, or None."""
    found = (typed := _text(name)) and _native("nc_catalog_alias", _CatalogAlias, *typed)
    return found and CatalogAlias(bool(found[0].implemented), chr(found[0].prefix) if found[0].prefix
                                  else None, *found[1])


def controller(kind, text, rest=None, active=False):
    """The controller's actions for one request; `send` each outcome tuple
    `(OUTCOME, done=0, gate=0, text="")` back. Ends after FINISHED."""
    (text_ptr, text_len), (rest_ptr, rest_len) = _text(text) or _text(""), _text(rest) or _text("")
    request = _Request(ABI, ctypes.sizeof(_Request), kind, int(active), int(rest is not None), 0,
                       text_ptr, text_len, rest_ptr, rest_len)
    redeliver = _Report(ABI, ctypes.sizeof(_Report), 10)  # NC_OUTCOME_REDELIVER
    again = {"again": lambda out: _lib().nc_controller_report(ctypes.byref(redeliver), out)}
    found = _native("nc_controller_begin", _Action, ctypes.byref(request), **again)
    while True:
        record, (line, key) = found
        outcome = yield Action(record.kind, line, key, bool(record.nested))
        if record.kind == FINISHED:
            return
        code, done, gate, message = (tuple(outcome) + (0, 0, ""))[:4]
        ptr, length = _text(message) or _text(repr(message))
        report = _Report(ABI, ctypes.sizeof(_Report), code, int(bool(done)), gate, 0, ptr, length)
        found = _native("nc_controller_report", _Action, ctypes.byref(report), **again)


# Selection family (#223): the host reports one row per named object; Rust decides.
APPLY_NONE, APPLY_VIEWPORT = 0, 1
SELECT_BAD_OBJECTS = 35
SELECT_NON_MANIFOLD = 36
OBJECT_INVALID = 1024
OBJECT_NON_MANIFOLD = 2048
_SelObject = type("_SelObject", (ctypes.Structure,), {"_fields_": [
    ("name", ctypes.c_void_p), ("name_len", _SIZE)] + [(n, _U32) for n in ("kind", "flags", "faces", "layer")] + [
    (f"{n}{s}", t) for n in ("groups", "user_text", "fingerprint") for s, t in (("", ctypes.c_void_p),
                                                                              ("_count", _SIZE))]})
_SelRequest = type("_SelRequest", (ctypes.Structure,), {"_fields_": [
    (n, _U32) for n in ("version", "size", "command", "apply")] + [
    (f"{n}{s}", t) for n in ("objects", "before", "wanted", "found") for s, t in (("", ctypes.c_void_p),
                                                                                ("_count", _SIZE))] + [
    (f"{n}{s}", t) for n in ("rows", "report") for s, t in (("", ctypes.c_void_p), ("_capacity", _SIZE),
                                                            ("_len", _SIZE))] + [
    ("has_report", _U32), ("reserved", _U32)] + [
    (f"{n}{s}", t) for n in ("groups", "arguments") for s, t in (("", ctypes.c_void_p), ("_count", _SIZE))]})


def _texts(names):
    buffers = [_buffer(str(name)) for name in names]
    array = (_Text * max(len(buffers), 1))(*[_Text(ctypes.cast(b, _Bytes), n) for b, n in buffers])
    return (buffers, array), ctypes.addressof(array), len(buffers)


def _selection(fn, command, rows, before, wanted=(), found=(), groups=(), args=()):
    """Call `fn` with `rows` = [(name, kind, flags, faces, groups, user_text, layer, fingerprint)],
    retrying once on CAPACITY."""
    keep, objects = [], []
    for name, kind, flags, faces, member, user, layer, print_ in rows:
        (data, length), ids = _buffer(name), (_U32 * max(len(member), 1))(*member)
        pairs = _texts([text for row in user for text in row])
        mark = _buffer(print_) if print_ is not None else (None, 0)
        keep += [data, ids, pairs, mark]
        objects.append(_SelObject(ctypes.cast(data, ctypes.c_void_p), length, kind, flags, faces, layer,
                                  ctypes.addressof(ids), len(member), pairs[1], pairs[2],
                                  mark[0] is not None and ctypes.addressof(mark[0]) or None, mark[1]))
    table = (_SelObject * max(len(objects), 1))(*objects)
    texts = [_texts(before), _texts(found), _texts(groups), _texts(args)]
    order = (_U32 * max(len(wanted), 1))(*wanted)
    size = max(len(rows) + len(before), 256)
    for _attempt in range(2):
        rows_out, report = (_U32 * size)(), (ctypes.c_uint8 * size)()
        record = _SelRequest(ABI, ctypes.sizeof(_SelRequest), command, 0, ctypes.addressof(table), len(rows),
                             *texts[0][1:], ctypes.addressof(order), len(wanted), *texts[1][1:],
                             ctypes.addressof(rows_out), size, 0, ctypes.addressof(report), size, 0, 0, 0,
                             *texts[2][1:], *texts[3][1:])
        status = fn(ctypes.byref(record))
        if status != CAPACITY:
            break
        size = max(record.rows_len, record.report_len, 1)
    if status:
        raise CommandError(f"native selection failed ({status})")
    line = bytes(report[:record.report_len]).decode("utf-8") if record.has_report else None
    return record.apply, list(rows_out[:record.rows_len]), line


def select_objects(command, rows, before, groups=(), args=()):
    """`(APPLY_*, rows to select, refusal line or None)`; rows past `len(rows)` index `before`."""
    return _selection(_lib().nc_selection_compute, command, rows, before, groups=groups, args=args)


_Threshold = type("_Threshold", (ctypes.Structure,), {"_fields_": [
    (n, _U32) for n in ("version", "size", "command", "input")] + [
    ("text", ctypes.c_void_p), ("text_len", _SIZE), ("limit", ctypes.c_double)] + [
    (n, _U32) for n in ("omit_points", "done")] + [
    (f"{n}{s}", t) for n in ("prompt", "message") for s, t in (("", ctypes.c_void_p), ("_capacity", _SIZE),
                                                               ("_len", _SIZE))] + [
    ("has_message", _U32), ("reserved", _U32)]})


def selection_threshold(command, limit, omit_points, line=None):
    """SelShortCrv/SelSmall prompt step (selection.rs): `(done, limit, omit_points, prompt, message)`.
    `limit` 0 means never answered; `line` None only renders the prompt."""
    data, length = _buffer(line or "")
    prompt, message = (ctypes.c_uint8 * 512)(), (ctypes.c_uint8 * 512)()
    record = _Threshold(ABI, ctypes.sizeof(_Threshold), command, int(line is not None),
                        ctypes.addressof(data), length, float(limit), int(bool(omit_points)), 0,
                        ctypes.addressof(prompt), 512, 0, ctypes.addressof(message), 512, 0, 0, 0)
    status = _lib().nc_selection_threshold(ctypes.byref(record))
    if status:
        raise CommandError(f"native selection prompt failed ({status})")
    text = lambda buf, n: bytes(buf[:n]).decode("utf-8")  # noqa: E731
    return (bool(record.done), record.limit, bool(record.omit_points), text(prompt, record.prompt_len),
            text(message, record.message_len) if record.has_message else None)


def selection_report(command, rows, before, wanted, found):
    """The report line for what the command added, or None when it prints nothing."""
    return _selection(_lib().nc_selection_report, command, rows, before, wanted, found)[2]


# Mode families (#729/#730), decided in native/command_core/src/other_commands/mode_plan.rs.
MODE_HIDE_SWAP, MODE_LOCK_SWAP, MODE_SHOW_SELECTED, MODE_UNLOCK_SELECTED = 1, 2, 3, 4
MODE_BEGIN, MODE_CONFIRM, MODE_READY, MODE_PROMPT = 0, 1, 0, 2
_P = ctypes.c_void_p


class _ModePlan(ctypes.Structure):
    _fields_ = [(n, t) for n, t in zip(
        "version size operation phase modes count targets target_count new_modes outcome changed "
        "message message_capacity message_len".split(),
        (_U32, _U32, _U32, _U32, _P, _SIZE, _P, _SIZE, _P, _U32, _U32, _P, _SIZE, _SIZE))]


def mode_plan(operation, phase, modes, targets=()):
    """`(outcome, new modes, message)` over `modes` (one Mode int per object row)."""
    rows, picks = (ctypes.c_uint8 * len(modes))(*modes), (_U32 * len(targets))(*targets)
    out, text = (ctypes.c_uint8 * len(modes))(), (ctypes.c_uint8 * 256)()
    record = _ModePlan(ABI, ctypes.sizeof(_ModePlan), operation, phase, ctypes.addressof(rows), len(modes),
                       ctypes.addressof(picks), len(targets), ctypes.addressof(out), 0, 0,
                       ctypes.addressof(text), 256, 0)
    status = _lib().nc_mode_plan(ctypes.byref(record))
    if status:
        raise CommandError(f"native mode plan failed ({status})")
    return record.outcome, list(out), bytes(text[:record.message_len]).decode("utf-8")


# PlanarSrf (#715), decided in native/command_core/src/other_commands/planarsrf_plan.rs.
PLANARSRF_CURVE, PLANARSRF_CLOSED, PLANARSRF_PLAN, PLANARSRF_RESULT, PLANARSRF_BUILD = 1, 2, 0, 1, 0


class _PlanarSrfPlan(ctypes.Structure):
    _fields_ = [(n, t) for n, t in zip(
        "version size phase outcome rows count names names_len built build message "
        "message_capacity message_len".split(),
        (_U32, _U32, _U32, _U32, _P, _SIZE, _P, _SIZE, _SIZE, _P, _P, _SIZE, _SIZE))]


def planarsrf_plan(phase, rows, names=(), built=0):
    """`(build mask or None, message)` for one PlanarSrf phase over `rows` (one flag byte each)."""
    flags, joined = (ctypes.c_uint8 * len(rows))(*rows), b"".join(n.encode() + b"\0" for n in names)
    names_buf, out = ctypes.create_string_buffer(joined, len(joined) or 1), (ctypes.c_uint8 * len(rows))()
    text = (ctypes.c_uint8 * 4096)()
    record = _PlanarSrfPlan(ABI, ctypes.sizeof(_PlanarSrfPlan), phase, 0, ctypes.addressof(flags), len(rows),
                            ctypes.addressof(names_buf), len(joined), built, ctypes.addressof(out),
                            ctypes.addressof(text), 4096, 0)
    status = _lib().nc_planarsrf_plan(ctypes.byref(record))
    if status:
        raise CommandError(f"native PlanarSrf plan failed ({status})")
    message = bytes(text[:record.message_len]).decode("utf-8")
    return (list(out) if record.outcome == PLANARSRF_BUILD else None), message


# Dir, decided in native/command_core/src/other_commands/dir_plan.rs.
DIR_OPTIONS, DIR_SHOWN, DIR_OPTION, DIR_INPUT = 0, 1, 2, 3
DIR_DONE, DIR_FLIP, DIR_CHOOSE = 1, 2, 3


def dir_plan(phase, kinds, text="", flipped=0):
    """`(action, names to flip, message)`; `kinds` maps each shown object's name to curve/surface."""
    names, fn = list(kinds), _lib().nc_dir_plan
    flags, data = bytes(k == "surface" for k in kinds.values()), "\0".join((*names, text)).encode()
    out = ctypes.create_string_buffer(len(data) + 8 * len(names) + 256)
    fn.argtypes = _U32, _SIZE, ctypes.c_char_p, _SIZE, ctypes.c_char_p, _SIZE, _P, _SIZE
    fn.restype = ctypes.c_ssize_t
    size = fn(phase, flipped, flags, len(flags), data, len(data), out, len(out))
    if size < 0:
        raise CommandError(f"native Dir plan failed ({-size})")
    head, message = out.raw[:size].decode().split("\0", 1)
    return int(head[0]), [names[int(row)] for row in head[1:].split(",") if row], message


def layer_plan(op, options, current, layers, objects, answers=()):
    """`(head, records)` from native/command_core/src/layer_commands.rs: head `ok`, `refuse` or
    `retry` (ask the last prompt again); `layers` = [(name, parent index or -1, flags)],
    `objects` = [(layer, flags, role bits)]. The last record is the report."""
    data = "\n".join([f"{op}\t{options}\t{current}", *("L\t%s\t%d\t%d" % row for row in layers),
                      *("O\t%d\t%d\t%d" % row for row in objects), *(f"A\t{a}" for a in answers)]).encode()
    fn, out = _lib().nc_layer_plan, ctypes.create_string_buffer(2 * len(data) + 4096)
    fn.argtypes, fn.restype = (ctypes.c_char_p, _SIZE, _P, _SIZE), ctypes.c_ssize_t
    size = fn(data, len(data), out, len(out))
    if size < 0:
        raise CommandError(f"native layer plan failed ({-size})")
    head, *rows = out.raw[:size].decode().split("\n")
    return head, [row.split("\t") for row in rows]
