"""Required Rust-backed planning and validation for FilletEdge/ChamferEdge options.

Python owns only OCCT/BRep topology extraction, exact kernel execution, document
updates, and single-step Undo recording. All edge-chain walking, face-edge
merging, previous-selection reconciliation, edit-recipe validation, and
trim-and-join execution planning run in ``narwhal_pure_core``. No Python
fallback implementation exists.
"""
from __future__ import annotations

import array
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_MAX_EDGES = 1_048_576
_SENTINEL_U32 = 0xA5A55A5A
_SENTINEL_LEN = 0xDEAD_BEEF

OK = 0
ERR_SHORT_BUFFER = 1
ERR_INVALID = -1
ERR_UNSUPPORTED = -2

EDGE_FLAG_SEAM_OR_DEGENERATE = 1 << 0
EDGE_FLAG_TANGENT = 1 << 1

CONTINUITY_MAP = {
    "Position": 0,
    "Tangency": 1,
    "Curvature": 2,
}

DIRECTION_MAP = {
    "Both": 0,
    "Forward": 1,
    "Backward": 2,
}

BEVEL_KIND_MAP = {
    "fillet": 0,
    "chamfer": 1,
}

EDIT_FLAG_HAS_BASE_RECIPE = 1 << 0
EDIT_FLAG_HAS_XFORM = 1 << 1
EDIT_FLAG_TRIM_AND_JOIN = 1 << 2
EDIT_FLAG_HAS_EXPLICIT_EDGES = 1 << 3
EDIT_FLAG_HAS_EDGE_TARGETS = 1 << 4
EDIT_FLAG_HAS_EDGE_RADII = 1 << 5
EDIT_FLAG_HAS_EDGE_ENDPOINTS = 1 << 6

EDIT_OK = 0
EDIT_ERROR_MESSAGES = {
    1: "object is not a matching {kind} recipe",
    2: "recipe has no rebuildable base solid",
    3: "cannot edit a transformed {kind}; undo or remodel on the base solid",
    4: "cannot edit an untrimmed {kind} surface sheet in place",
    5: "recipe bevel size must be finite and positive",
    6: "recipe has an invalid or duplicate edge list",
    7: "recipe has malformed edge targets",
    8: "recipe has malformed or unsupported edge radius laws",
    9: "recipe has malformed edge endpoints",
}

TRIM_ACTION_REPLACE_SOLID = 0
TRIM_ACTION_ADD_SURFACES_KEEP_INPUT = 1

_U32P = ctypes.POINTER(ctypes.c_uint32)
_F64P = ctypes.POINTER(ctypes.c_double)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)


class _BevelEdgeRecord(ctypes.Structure):
    _fields_ = [
        ("edge_id", ctypes.c_uint32),
        ("flags", ctypes.c_uint32),
        ("v0", ctypes.c_uint32),
        ("v1", ctypes.c_uint32),
        ("p0", ctypes.c_double * 3),
        ("p1", ctypes.c_double * 3),
        ("t0", ctypes.c_double * 3),
        ("t1", ctypes.c_double * 3),
    ]


_RECORDP = ctypes.POINTER(_BevelEdgeRecord)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeBevelOptionsError(RuntimeError):
    """Required native bevel-options support is missing, stale, or invalid."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeBevelOptionsError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _binding():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    path = (Path(signature[1]).expanduser() if signature[0] == "env"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeBevelOptionsError(
                    f"Bevel options native ABI mismatch: {path}"
                )

            edge_chain = lib.narwhal_pure_core_bevel_edge_chain_v1
            edge_chain.argtypes = [
                _RECORDP, ctypes.c_size_t, ctypes.c_uint32,
                ctypes.c_uint32, ctypes.c_uint32, ctypes.c_double, ctypes.c_double,
                _U32P, ctypes.c_size_t, _SIZEP,
                _F64P, ctypes.c_size_t, _SIZEP,
            ]
            edge_chain.restype = ctypes.c_int32

            face_edges = lib.narwhal_pure_core_bevel_face_edges_v1
            face_edges.argtypes = [
                _U32P, ctypes.c_size_t,
                _U32P, ctypes.c_size_t,
                _U32P, ctypes.c_size_t,
                _U32P, ctypes.c_size_t,
                _U32P, ctypes.c_size_t,
                _SIZEP, _SIZEP, _SIZEP,
            ]
            face_edges.restype = ctypes.c_int32

            prev_sel = lib.narwhal_pure_core_bevel_previous_selection_v1
            prev_sel.argtypes = [
                _U32P, ctypes.c_size_t,
                _U32P, ctypes.c_size_t,
                _U32P, ctypes.c_size_t,
                _U32P, ctypes.c_size_t,
                _SIZEP, _SIZEP, _SIZEP, _SIZEP,
            ]
            prev_sel.restype = ctypes.c_int32

            validate_edit = lib.narwhal_pure_core_bevel_validate_edit_v1
            validate_edit.argtypes = [
                ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_double,
                _U32P, ctypes.c_size_t, ctypes.c_size_t,
                _F64P, ctypes.c_size_t, ctypes.c_size_t,
            ]
            validate_edit.restype = ctypes.c_int32

            trim_plan = lib.narwhal_pure_core_bevel_trim_plan_v1
            trim_plan.argtypes = [
                ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32,
                ctypes.c_size_t, _U32P,
            ]
            trim_plan.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeBevelOptionsError(
                f"required bevel-options native library missing or stale: {path}: {exc}"
            ) from exc
        fns = {
            "edge_chain": edge_chain,
            "face_edges": face_edges,
            "previous_selection": prev_sel,
            "validate_edit": validate_edit,
            "trim_plan": trim_plan,
        }
        _cache = (signature, fns, lib)
        return fns


def _pack_u32(values, label):
    normalized = []
    for raw in values:
        if type(raw) is bool or not isinstance(raw, int) or not 0 <= raw <= 0xFFFF_FFFF:
            raise ValueError(f"{label} entries must be unsigned 32-bit integers, got {raw!r}")
        normalized.append(raw)
    if len(normalized) > _MAX_EDGES:
        raise ValueError(f"{label} count out of bounds: {len(normalized)}")
    if not normalized:
        return None, None, 0
    if array.array("I").itemsize == 4:
        buf = array.array("I", normalized)
        view = (ctypes.c_uint32 * len(buf)).from_buffer(buf)
        return buf, view, len(buf)
    view = (ctypes.c_uint32 * len(normalized))(*normalized)
    return view, view, len(normalized)


def _alloc_u32(capacity):
    if capacity == 0:
        return None, None
    if array.array("I").itemsize == 4:
        buf = array.array("I", [_SENTINEL_U32]) * capacity
        view = (ctypes.c_uint32 * capacity).from_buffer(buf)
        return buf, view
    buf = (ctypes.c_uint32 * capacity)(*([_SENTINEL_U32] * capacity))
    return buf, buf


def plan_edge_chain(records, start_edge_id, continuity="Tangency",
                    angle_tolerance_deg=1.0, gap_tolerance=0.0, direction="Both"):
    """Walk an edge chain in Rust and return ``(edge_ids_list, branch_points_list)``."""
    global _native_calls
    if continuity not in CONTINUITY_MAP:
        raise ValueError(f"unknown ChainContinuity {continuity!r}")
    if direction not in DIRECTION_MAP:
        raise ValueError(f"unknown chain Direction {direction!r}")
    if type(start_edge_id) is bool or not isinstance(start_edge_id, int) or start_edge_id < 1:
        raise ValueError(f"invalid start_edge_id {start_edge_id!r}")
    angle_f = float(angle_tolerance_deg)
    gap_f = float(gap_tolerance)
    if not (math.isfinite(angle_f) and 0.0 <= angle_f <= 180.0):
        raise ValueError(f"AngleTolerance must be between 0 and 180 degrees (got {angle_tolerance_deg})")
    if not (math.isfinite(gap_f) and gap_f >= 0.0):
        raise ValueError(f"GapTolerance must be zero or positive (got {gap_tolerance})")

    rec_list = list(records)
    if len(rec_list) > _MAX_EDGES:
        raise ValueError(f"edge count out of bounds: {len(rec_list)}")
    c_records = (_BevelEdgeRecord * len(rec_list))() if rec_list else None
    for idx, rec in enumerate(rec_list):
        c_records[idx] = _BevelEdgeRecord(
            int(rec["edge_id"]),
            int(rec.get("flags", 0)),
            int(rec.get("v0", 0)),
            int(rec.get("v1", 0)),
            (ctypes.c_double * 3)(*(float(v) for v in rec["p0"])),
            (ctypes.c_double * 3)(*(float(v) for v in rec["p1"])),
            (ctypes.c_double * 3)(*(float(v) for v in rec["t0"])),
            (ctypes.c_double * 3)(*(float(v) for v in rec["t1"])),
        )

    fn = _binding()["edge_chain"]
    edge_cap = max(len(rec_list), 1)
    branch_cap = 4
    while True:
        out_edges_buf, out_edges_ptr = _alloc_u32(edge_cap)
        out_branches_buf = (ctypes.c_double * (branch_cap * 3))()
        out_edge_len = ctypes.c_size_t(_SENTINEL_LEN)
        out_branch_len = ctypes.c_size_t(_SENTINEL_LEN)
        code = fn(
            c_records,
            len(rec_list),
            start_edge_id,
            CONTINUITY_MAP[continuity],
            DIRECTION_MAP[direction],
            angle_f,
            gap_f,
            out_edges_ptr,
            edge_cap,
            ctypes.byref(out_edge_len),
            out_branches_buf,
            branch_cap,
            ctypes.byref(out_branch_len),
        )
        if code == ERR_SHORT_BUFFER:
            edge_cap = max(edge_cap, out_edge_len.value)
            branch_cap = max(branch_cap, out_branch_len.value)
            continue
        if code == ERR_UNSUPPORTED:
            raise ValueError("ChainContinuity=Curvature is not implemented yet -- use Position or Tangency")
        if code != OK:
            raise ValueError(f"edge chain planning failed ({code})")
        _native_calls += 1
        edges = [int(out_edges_buf[i]) for i in range(out_edge_len.value)]
        branches = [
            (float(out_branches_buf[i * 3]),
             float(out_branches_buf[i * 3 + 1]),
             float(out_branches_buf[i * 3 + 2]))
            for i in range(out_branch_len.value)
        ]
        return edges, branches


def plan_face_edges(face_edges, face_edge_flags, valid_edges, existing_selected):
    """Merge non-seam/non-degenerate face edges into existing selection via Rust."""
    global _native_calls
    _f_own, f_ptr, f_len = _pack_u32(face_edges, "face_edges")
    _fl_own, fl_ptr, fl_len = _pack_u32(face_edge_flags, "face_edge_flags")
    _v_own, v_ptr, v_len = _pack_u32(valid_edges, "valid_edges")
    _e_own, e_ptr, e_len = _pack_u32(existing_selected, "existing_selected")

    fn = _binding()["face_edges"]
    cap = max(e_len + f_len, 1)
    while True:
        out_buf, out_ptr = _alloc_u32(cap)
        out_len = ctypes.c_size_t(_SENTINEL_LEN)
        out_added = ctypes.c_size_t(_SENTINEL_LEN)
        out_skipped = ctypes.c_size_t(_SENTINEL_LEN)
        code = fn(
            f_ptr, f_len,
            fl_ptr, fl_len,
            v_ptr, v_len,
            e_ptr, e_len,
            out_ptr, cap,
            ctypes.byref(out_len),
            ctypes.byref(out_added),
            ctypes.byref(out_skipped),
        )
        if code == ERR_SHORT_BUFFER:
            cap = max(cap + 1, out_len.value)
            continue
        if code != OK:
            if out_buf is not None and any(v != _SENTINEL_U32 for v in out_buf):
                raise NativeBevelOptionsError("face_edges native error wrote output buffer")
            raise ValueError(f"face-edge selection planning failed ({code})")
        _native_calls += 1
        merged = tuple(int(out_buf[i]) for i in range(out_len.value)) if out_len.value else ()
        return {
            "merged": merged,
            "added": int(out_added.value),
            "skipped_seam": int(out_skipped.value),
        }


def plan_previous_selection(previous_edges, valid_edges, current_selected):
    """Reconcile a remembered edge selection against the current solid via Rust."""
    global _native_calls
    _p_own, p_ptr, p_len = _pack_u32(previous_edges, "previous_edges")
    _v_own, v_ptr, v_len = _pack_u32(valid_edges, "valid_edges")
    _c_own, c_ptr, c_len = _pack_u32(current_selected, "current_selected")

    fn = _binding()["previous_selection"]
    cap = max(c_len + p_len, 1)
    while True:
        out_buf, out_ptr = _alloc_u32(cap)
        out_len = ctypes.c_size_t(_SENTINEL_LEN)
        out_restored = ctypes.c_size_t(_SENTINEL_LEN)
        out_added = ctypes.c_size_t(_SENTINEL_LEN)
        out_missing = ctypes.c_size_t(_SENTINEL_LEN)
        code = fn(
            p_ptr, p_len,
            v_ptr, v_len,
            c_ptr, c_len,
            out_ptr, cap,
            ctypes.byref(out_len),
            ctypes.byref(out_restored),
            ctypes.byref(out_added),
            ctypes.byref(out_missing),
        )
        if code == ERR_SHORT_BUFFER:
            cap = max(cap + 1, out_len.value)
            continue
        if code != OK:
            if out_buf is not None and any(v != _SENTINEL_U32 for v in out_buf):
                raise NativeBevelOptionsError("previous_selection native error wrote output buffer")
            raise ValueError(f"previous edge selection planning failed ({code})")
        _native_calls += 1
        merged = tuple(int(out_buf[i]) for i in range(out_len.value)) if out_len.value else ()
        return {
            "merged": merged,
            "restored": int(out_restored.value),
            "added": int(out_added.value),
            "missing": int(out_missing.value),
        }


def validate_edit_recipe(expected_kind, recipe):
    """Validate a durable bevel recipe for ``Edit`` via Rust.

    Returns ``None`` when valid, or an actionable error message string.
    """
    global _native_calls
    if expected_kind not in BEVEL_KIND_MAP:
        raise ValueError(f"unknown expected bevel kind {expected_kind!r}")
    if not isinstance(recipe, dict):
        return f"object has no rebuildable {expected_kind} recipe"

    actual_raw = recipe.get("kind")
    actual_kind = BEVEL_KIND_MAP.get(actual_raw, 2)
    flags = 0
    if isinstance(recipe.get("a"), dict):
        flags |= EDIT_FLAG_HAS_BASE_RECIPE
    if recipe.get("xform"):
        flags |= EDIT_FLAG_HAS_XFORM
    if recipe.get("trim_and_join", True):
        flags |= EDIT_FLAG_TRIM_AND_JOIN

    raw_edges = recipe.get("edges")
    edge_ids = []
    if raw_edges is not None:
        flags |= EDIT_FLAG_HAS_EXPLICIT_EDGES
        if not isinstance(raw_edges, (list, tuple)):
            return EDIT_ERROR_MESSAGES[6].format(kind=expected_kind)
        for item in raw_edges:
            if type(item) is bool or not isinstance(item, int) or item < 0 or item > 0xFFFF_FFFF:
                return EDIT_ERROR_MESSAGES[6].format(kind=expected_kind)
            edge_ids.append(item)

    raw_targets = recipe.get("edge_targets")
    target_count = 0
    if raw_targets is not None:
        flags |= EDIT_FLAG_HAS_EDGE_TARGETS
        if not isinstance(raw_targets, (list, tuple)):
            return EDIT_ERROR_MESSAGES[7].format(kind=expected_kind)
        target_count = len(raw_targets)

    raw_radii = recipe.get("edge_radii")
    flat_radii = []
    radii_pair_count = 0
    if raw_radii is not None:
        flags |= EDIT_FLAG_HAS_EDGE_RADII
        if not isinstance(raw_radii, (list, tuple)):
            return EDIT_ERROR_MESSAGES[8].format(kind=expected_kind)
        for pair in raw_radii:
            if not isinstance(pair, (list, tuple)) or len(pair) != 2:
                return EDIT_ERROR_MESSAGES[8].format(kind=expected_kind)
            try:
                flat_radii.append(float(pair[0]))
                flat_radii.append(float(pair[1]))
            except (TypeError, ValueError):
                return EDIT_ERROR_MESSAGES[8].format(kind=expected_kind)
        radii_pair_count = len(raw_radii)

    raw_endpoints = recipe.get("edge_endpoints")
    endpoint_count = 0
    if raw_endpoints is not None:
        flags |= EDIT_FLAG_HAS_EDGE_ENDPOINTS
        if not isinstance(raw_endpoints, (list, tuple)):
            return EDIT_ERROR_MESSAGES[9].format(kind=expected_kind)
        endpoint_count = len(raw_endpoints)

    try:
        size = float(recipe.get("size", float("nan")))
    except (TypeError, ValueError):
        size = float("nan")

    _e_own, e_ptr, e_len = _pack_u32(edge_ids, "edge_ids")
    r_buf = (ctypes.c_double * len(flat_radii))(*flat_radii) if flat_radii else None

    fn = _binding()["validate_edit"]
    code = fn(
        BEVEL_KIND_MAP[expected_kind],
        actual_kind,
        flags,
        size,
        e_ptr,
        e_len,
        target_count,
        r_buf,
        radii_pair_count,
        endpoint_count,
    )
    _native_calls += 1
    if code == EDIT_OK:
        return None
    if code in EDIT_ERROR_MESSAGES:
        return EDIT_ERROR_MESSAGES[code].format(kind=expected_kind)
    raise NativeBevelOptionsError(f"validate_edit native protocol failure ({code})")


def plan_trim_and_join(trim_and_join, is_edit_session, is_chamfer, edge_count):
    """Compute the execution and recipe-recording policy for ``TrimAndJoin`` via Rust."""
    global _native_calls
    if type(edge_count) is bool or not isinstance(edge_count, int) or edge_count < 0:
        raise ValueError(f"edge_count must be a non-negative integer, got {edge_count!r}")
    out_buf, out_ptr = _alloc_u32(4)
    fn = _binding()["trim_plan"]
    code = fn(
        1 if trim_and_join else 0,
        1 if is_edit_session else 0,
        1 if is_chamfer else 0,
        edge_count,
        out_ptr,
    )
    if code == ERR_UNSUPPORTED:
        raise ValueError(
            "TrimAndJoin=No is not supported while editing an existing solid bevel in place"
        )
    if code != OK:
        if any(v != _SENTINEL_U32 for v in out_buf):
            raise NativeBevelOptionsError("trim_plan native error wrote output buffer")
        raise ValueError(f"trim_and_join planning failed ({code})")
    _native_calls += 1
    return {
        "replace_input": out_buf[0] == TRIM_ACTION_REPLACE_SOLID,
        "require_airtight": bool(out_buf[1]),
        "record_trim_flag": bool(out_buf[2]),
        "keep_previous_selection": bool(out_buf[3]),
    }


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
