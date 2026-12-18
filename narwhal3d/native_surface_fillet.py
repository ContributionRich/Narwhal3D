"""Required Rust-backed SurfaceFillet policy and section geometry.

Python owns only the rhino3dm/OCCT host integration: extracting exact surfaces,
sampling shared edges, sewing the exact shell, running the exact OCCT fillet and
updating the document. Option validation, two-set selection validation,
tangent-chain propagation, the conic cross-section, continuity measurement,
Bezier span policy and end-condition planning run in ``narwhal_pure_core``
(``native/pure_core/src/surface_fillet.rs``). No Python fallback implementation
exists: a missing, stale or refusing library raises ``NativeSurfaceFilletError``
instead of replaying the policy in Python.
"""
from __future__ import annotations

import ctypes
import os
from pathlib import Path
import sys
import threading
from typing import NamedTuple

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"

#: Result codes of the pure-core SurfaceFillet exports.
FIL_OK = 0
FIL_REFUSED = 1
FIL_ERR_INPUT = -2
FIL_ERR_CAPACITY = -3
FIL_ERR_GEOMETRY = -4
FIL_ERR_RADIUS = -11
FIL_ERR_CONTINUITY = -12
FIL_ERR_SHARPNESS = -13
FIL_ERR_OUTPUT = -14
FIL_ERR_TRIM = -15
FIL_ERR_END = -16
FIL_ERR_TOLERANCE = -17

#: User-facing text for every named option refusal.
OPTION_ERROR_MESSAGES = {
    FIL_ERR_INPUT: "malformed SurfaceFillet option record",
    FIL_ERR_CAPACITY: "SurfaceFillet option output buffer is too small",
    FIL_ERR_RADIUS: "the fillet radius must be finite and positive",
    FIL_ERR_CONTINUITY: "continuity must be G1 (tangent) or G2 (curvature)",
    FIL_ERR_SHARPNESS: "the sharpness must be a finite conic shape parameter",
    FIL_ERR_OUTPUT: "output type must be B-spline or Bezier",
    FIL_ERR_TRIM: "trim mode must be No, Keep or Delete",
    FIL_ERR_END: "an end condition kind or distance is invalid",
    FIL_ERR_TOLERANCE: "the angle tolerance must be 0..90 degrees and the gap tolerance zero or positive",
}

#: Option value maps shared with the command.
CONTINUITY_CODES = {"G1": 1, "G2": 2}
CONTINUITY_NAMES = {value: name for name, value in CONTINUITY_CODES.items()}
OUTPUT_CODES = {"BSpline": 0, "Bezier": 1}
OUTPUT_NAMES = {value: name for name, value in OUTPUT_CODES.items()}
TRIM_CODES = {"No": 0, "Keep": 1, "Delete": 2}
TRIM_NAMES = {value: name for name, value in TRIM_CODES.items()}
END_CODES = {"Natural": 0, "Extent": 1, "TrimToBoundary": 2}
END_NAMES = {value: name for name, value in END_CODES.items()}

#: Pair status bits.
PAIR_ANGLE = 1
PAIR_GAP = 2
PAIR_TANGENT = 4

#: Summary code bits.
CODE_DISCONNECTED_A = 1
CODE_DISCONNECTED_B = 2
CODE_OVERLAP = 4
CODE_GAP = 8
CODE_TANGENT = 16

_F64P = ctypes.POINTER(ctypes.c_double)
_U32P = ctypes.POINTER(ctypes.c_uint32)
_U64P = ctypes.POINTER(ctypes.c_uint64)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

#: key -> (symbol, argument types). The record has a fixed shape per export.
_FUNCTIONS = {
    "options": ("narwhal_pure_core_surface_fillet_options_v1",
                [_F64P, ctypes.c_size_t, _F64P, ctypes.c_size_t]),
    "chain": ("narwhal_pure_core_surface_fillet_chain_v1",
              [ctypes.c_size_t, ctypes.c_size_t,
               _U64P, _U32P, _U32P, _U32P, _U32P, _U32P, _F64P, _F64P,
               ctypes.c_size_t, ctypes.c_double, ctypes.c_double,
               _F64P, ctypes.c_size_t, _U32P, ctypes.c_size_t, _U32P, ctypes.c_size_t,
               _F64P, ctypes.c_size_t]),
    "continuity": ("narwhal_pure_core_surface_fillet_continuity_v1",
                   [_F64P, ctypes.c_size_t, ctypes.c_double, ctypes.c_double,
                    _F64P, ctypes.c_size_t]),
    "section": ("narwhal_pure_core_surface_fillet_section_v1",
                [_F64P, _F64P, _F64P, ctypes.c_double, ctypes.c_uint32,
                 _F64P, ctypes.c_size_t]),
    "spans": ("narwhal_pure_core_surface_fillet_spans_v1",
              [_F64P, ctypes.c_size_t, ctypes.c_uint32, _F64P, ctypes.c_size_t, _SIZEP]),
    "ends": ("narwhal_pure_core_surface_fillet_ends_v1",
             [ctypes.c_uint32, ctypes.c_double, ctypes.c_uint32, ctypes.c_double,
              ctypes.c_uint32, ctypes.c_double, ctypes.c_double, ctypes.c_double,
              _F64P, ctypes.c_size_t]),
}


class NativeSurfaceFilletError(RuntimeError):
    """Required native SurfaceFillet support is missing, stale, or failed to run."""


class _Binding(NamedTuple):
    signature: tuple
    library: ctypes.CDLL
    functions: dict


_lock = threading.Lock()
_cache: _Binding | None = None


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeSurfaceFilletError(
            "NARWHAL_PURE_CORE is set to an empty string; refusing to fall back "
            "to the packaged library")
    return ("env", explicit)


def _binding() -> _Binding:
    """The single cached binding for the current ``NARWHAL_PURE_CORE`` signature."""
    global _cache
    signature = _signature_from_env()
    cached = _cache
    if cached is not None and cached.signature == signature:
        return cached
    path = (Path(signature[1]).expanduser() if signature[0] == "env"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        cached = _cache
        if cached is not None and cached.signature == signature:
            return cached
        if not path.is_file():
            raise NativeSurfaceFilletError(
                f"required pure-core SurfaceFillet library is missing: {path}")
        try:
            library = ctypes.CDLL(str(path))
        except OSError as exc:
            raise NativeSurfaceFilletError(
                f"required pure-core SurfaceFillet library cannot be loaded: {path}: {exc}") from exc
        try:
            version = library.narwhal_pure_core_abi_version
        except AttributeError as exc:
            raise NativeSurfaceFilletError(
                f"required pure-core SurfaceFillet library has no ABI version: {path}") from exc
        version.argtypes, version.restype = [], ctypes.c_uint32
        if version() != _ABI_VERSION:
            raise NativeSurfaceFilletError(
                f"required pure-core SurfaceFillet ABI version mismatch at {path}")
        functions = {}
        for key, (symbol, argument_types) in _FUNCTIONS.items():
            try:
                function = getattr(library, symbol)
            except AttributeError as exc:
                raise NativeSurfaceFilletError(
                    f"required pure-core SurfaceFillet export {symbol} is missing from {path}") from exc
            function.argtypes = argument_types
            function.restype = ctypes.c_int32
            functions[key] = function
        bound = _Binding(signature, library, functions)
        _cache = bound
        return bound


def _function(key):
    return _binding().functions[key]


def available() -> bool:
    """True when every required SurfaceFillet export is loaded (raises otherwise)."""
    _binding()
    return True


def _f64(values):
    return (ctypes.c_double * len(values))(*(float(value) for value in values))


def _u32(values):
    return (ctypes.c_uint32 * len(values))(*(int(value) for value in values))


def _u64(values):
    return (ctypes.c_uint64 * len(values))(*(int(value) for value in values))


def _fail(code):
    """Raise the named error a refused option code carries."""
    raise ValueError(OPTION_ERROR_MESSAGES.get(code, f"SurfaceFillet refused (status {code})"))


def normalize_options(radius, continuity="G1", sharpness=None,
                      output="BSpline", trim="Keep", start=("Natural", 0.0),
                      end=("Natural", 0.0), chain=False,
                      angle_tolerance=1.0, gap_tolerance=0.0):
    """Validate options in Rust; returns the normalized option dict.

    Raises ValueError with a named message for a bad radius, continuity, output,
    trim, end condition or tolerance. A finite sharpness outside the open conic
    range is clamped, and ``sharpness_clamped`` says so.
    """
    try:
        continuity_code = CONTINUITY_CODES[continuity]
    except KeyError:
        raise ValueError(OPTION_ERROR_MESSAGES[FIL_ERR_CONTINUITY]) from None
    try:
        output_code = OUTPUT_CODES[output]
    except KeyError:
        raise ValueError(OPTION_ERROR_MESSAGES[FIL_ERR_OUTPUT]) from None
    try:
        trim_code = TRIM_CODES[trim]
    except KeyError:
        raise ValueError(OPTION_ERROR_MESSAGES[FIL_ERR_TRIM]) from None
    try:
        start_kind, start_distance = END_CODES[start[0]], float(start[1])
        end_kind, end_distance = END_CODES[end[0]], float(end[1])
    except (KeyError, TypeError, ValueError, IndexError):
        raise ValueError(OPTION_ERROR_MESSAGES[FIL_ERR_END]) from None
    sharpness_slot = -1.0 if sharpness is None else float(sharpness)
    record = [float(radius), float(continuity_code), sharpness_slot, float(output_code),
              float(trim_code), float(start_kind), start_distance, float(end_kind),
              end_distance, 1.0 if chain else 0.0, float(angle_tolerance),
              float(gap_tolerance)]
    out = (ctypes.c_double * 16)()
    code = _function("options")(_f64(record), len(record), out, len(out))
    if code != FIL_OK:
        _fail(code)
    return {
        "radius": out[0],
        "continuity": CONTINUITY_NAMES[int(out[1])],
        "sharpness": None if out[2] < 0.0 else out[2],
        "sharpness_clamped": bool(out[12]),
        "output": OUTPUT_NAMES[int(out[3])],
        "trim": TRIM_NAMES[int(out[4])],
        "start": (END_NAMES[int(out[5])], out[6]),
        "end": (END_NAMES[int(out[7])], out[8]),
        "chain": bool(out[9]),
        "angle_tolerance": out[10],
        "gap_tolerance": out[11],
    }


def validate_chain(a_count, b_count, surface_ids, pairs, samples,
                   angle_tolerance=1.0, gap_tolerance=0.0):
    """Validate the two selection sets and propagate tangent chains in Rust.

    ``pairs`` is a sequence of ``(i, j, kind, end0, end1, first_sample,
    sample_count)`` where ``kind`` is 0 for a same-side adjacency and 1 for a
    cross-side fillet link, ``end0``/``end1`` are the shared-edge end points and
    the sample range indexes ``samples``. ``samples`` is a sequence of
    ``(p_i, n_i, p_j, n_j)``.

    Returns ``{"pairs": [...], "components": [...], "summary": {...}}``; a
    summary ``code`` with a refusal bit means the selection is invalid (the
    caller names the offending surfaces).
    """
    total = a_count + b_count
    ids = _u64(surface_ids)
    pair_i = _u32([pair[0] for pair in pairs])
    pair_j = _u32([pair[1] for pair in pairs])
    pair_kind = _u32([pair[2] for pair in pairs])
    pair_first = _u32([pair[5] for pair in pairs])
    pair_count = _u32([pair[6] for pair in pairs])
    ends = _f64([c for pair in pairs for end in (pair[3], pair[4]) for c in end])
    flat_samples = _f64([c for sample in samples for vector in sample for c in vector])
    out_pairs = (ctypes.c_double * (6 * len(pairs)))()
    out_components = (ctypes.c_uint32 * total)()
    out_g1_components = (ctypes.c_uint32 * total)()
    out_summary = (ctypes.c_double * 20)()
    code = _function("chain")(
        a_count, b_count, ids,
        pair_i, pair_j, pair_kind, pair_first, pair_count, ends, flat_samples,
        len(pairs), float(angle_tolerance), float(gap_tolerance),
        out_pairs, len(out_pairs), out_components, len(out_components),
        out_g1_components, len(out_g1_components),
        out_summary, len(out_summary))
    if code < 0:
        _fail(code)
    reports = [{
        "status": int(out_pairs[k * 6]),
        "max_gap": out_pairs[k * 6 + 1],
        "max_angle_deg": out_pairs[k * 6 + 2],
        "topology_component": int(out_pairs[k * 6 + 3]),
        "g1_component": int(out_pairs[k * 6 + 4]),
        "chain_position": int(out_pairs[k * 6 + 5]),
    } for k in range(len(pairs))]
    summary = {
        "code": int(out_summary[0]),
        "a_count": int(out_summary[1]),
        "b_count": int(out_summary[2]),
        "pair_count": int(out_summary[3]),
        "a_components": int(out_summary[4]),
        "b_components": int(out_summary[5]),
        "cross_pairs": int(out_summary[6]),
        "overlaps": int(out_summary[7]),
        "gap_failures": int(out_summary[8]),
        "angle_failures": int(out_summary[9]),
        "worst_gap": out_summary[10],
        "worst_gap_pair": int(out_summary[11]),
        "worst_angle_deg": out_summary[12],
        "worst_angle_pair": int(out_summary[13]),
        "closed_chain": bool(out_summary[14]),
        "chain_length": int(out_summary[15]),
        "chain_components": int(out_summary[16]),
        "tangent_pairs": int(out_summary[17]),
        "branches": int(out_summary[18]),
    }
    return {"pairs": reports, "components": list(out_components),
            "g1_components": list(out_g1_components), "summary": summary}


def measure_continuity(stations, g1_tolerance_rad, g2_tolerance):
    """Measure G0/G1/G2 from station rows ``(p1, t1, k1, p2, t2, k2)``."""
    flat = _f64([c for station in stations for vector in station for c in vector])
    out = (ctypes.c_double * 9)()
    code = _function("continuity")(
        flat, len(stations), float(g1_tolerance_rad), float(g2_tolerance), out, len(out))
    if code < 0:
        _fail(code)
    return {
        "max_gap": out[0],
        "max_angle_rad": out[1],
        "max_angle_deg": out[2],
        "max_curvature_difference": out[3],
        "g1_pass": bool(out[4]),
        "g2_pass": bool(out[5]),
        "worst_gap_station": int(out[6]),
        "worst_angle_station": int(out[7]),
        "worst_curvature_station": int(out[8]),
    }


def conic_section(p0, p1, p2, sharpness=None):
    """The fillet cross-section through two contacts with tangents meeting at ``p1``.

    ``sharpness=None`` is the circular rolling-ball section; otherwise it is the
    conic shape parameter (clamped into its open range).
    """
    a, b, c = (_f64(point) for point in (p0, p1, p2))
    out = (ctypes.c_double * 12)()
    code = _function("section")(
        a, b, c, 0.0 if sharpness is None else float(sharpness),
        0 if sharpness is None else 1, out, len(out))
    if code < 0:
        _fail(code)
    return {
        "p0": tuple(out[0:3]),
        "p1": tuple(out[3:6]),
        "p2": tuple(out[6:9]),
        "weight": out[9],
        "sharpness": out[10],
        "kind": "Circular" if int(out[11]) == 0 else "Conic",
    }


def bezier_spans(knots, degree):
    """Spans of one knot vector with the exact knot insertions to Bezier form."""
    values = _f64(knots)
    count = ctypes.c_size_t(0)
    code = _function("spans")(values, len(knots), int(degree), None, 0, ctypes.byref(count))
    if code == FIL_ERR_CAPACITY:
        out = (ctypes.c_double * (5 * count.value))()
        code = _function("spans")(values, len(knots), int(degree), out, len(out),
                                  ctypes.byref(count))
    else:
        out = None
    if code < 0:
        _fail(code)
    return [{
        "start": out[k * 5],
        "end": out[k * 5 + 1],
        "inserts_at_start": int(out[k * 5 + 2]),
        "inserts_at_end": int(out[k * 5 + 3]),
        "is_bezier": bool(out[k * 5 + 4]),
    } for k in range(count.value)]


def plan_ends(start=("Natural", 0.0), end=("Natural", 0.0), closed=False,
              fillet_length=1.0, start_margin=0.0, end_margin=0.0):
    """Plan start/end conditions; a refusal code means the request is impossible."""
    try:
        start_kind, start_distance = END_CODES[start[0]], float(start[1])
        end_kind, end_distance = END_CODES[end[0]], float(end[1])
    except (KeyError, TypeError, ValueError, IndexError):
        raise ValueError(OPTION_ERROR_MESSAGES[FIL_ERR_END]) from None
    out = (ctypes.c_double * 8)()
    code = _function("ends")(
        start_kind, start_distance, end_kind, end_distance, 1 if closed else 0,
        float(fillet_length), float(start_margin), float(end_margin), out, len(out))
    if code < 0:
        _fail(code)
    return {
        "start_kind": END_NAMES[int(out[0])],
        "start_trim": out[1],
        "end_kind": END_NAMES[int(out[2])],
        "end_trim": out[3],
        "closed_ignored": bool(out[4]),
        "start_refusal": int(out[5]),
        "end_refusal": int(out[6]),
        "combined_refusal": int(out[7]),
        "accepted": code == FIL_OK,
    }
