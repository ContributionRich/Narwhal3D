"""Thin fail-closed ctypes adapter for native/ui_core snap-marker ABI 1 (#822)."""

from __future__ import annotations

import ctypes as C
from dataclasses import dataclass

from . import native_textfield

ABI_VERSION = 1
STATUS_OK = 0
STATUS_ERR_ARG = 1
STATUS_ERR_SHORT = 3
STATUS_ERR_OVERFLOW = 4

FLAG_HAS_SNAP_PANE = 1 << 0
FLAG_HAS_PROJECTED_XY = 1 << 1

MAX_LABEL_BYTES = 4096
MAX_ENDPOINT_COUNT = 8


class SnapMarkerNativeError(RuntimeError):
    """Raised when narwhal_ui_core snap-marker ABI 1 is unavailable or fails."""


@dataclass(frozen=True)
class SnapMarkerSnapshot:
    """Immutable pixel-space snap marker snapshot returned by native/ui_core."""

    endpoints: tuple[tuple[float, float], ...]
    flat_xy: tuple[float, ...]
    label_baseline: tuple[float, float]
    label: str
    outline_color: tuple[float, float, float, float]
    label_color: tuple[float, float, float, float]
    label_font_size: float
    label_font_id: int
    revision: int


class _SnapMarkerInput(C.Structure):
    _fields_ = [
        ("pane_x", C.c_int64),
        ("pane_y", C.c_int64),
        ("snap_pane_x", C.c_int64),
        ("snap_pane_y", C.c_int64),
        ("projected_x", C.c_double),
        ("projected_y", C.c_double),
        ("half_size", C.c_double),
        ("outline_color", C.c_double * 4),
        ("label_color", C.c_double * 4),
        ("label_font_size", C.c_double),
        ("revision", C.c_uint64),
        ("label_font_id", C.c_uint32),
        ("flags", C.c_uint32),
        ("reserved", C.c_uint32 * 2),
    ]


class _SnapMarkerOutput(C.Structure):
    _fields_ = [
        ("revision", C.c_uint64),
        ("visible", C.c_uint32),
        ("endpoint_count", C.c_uint32),
        ("has_label", C.c_uint32),
        ("label_font_id", C.c_uint32),
        ("endpoints", C.c_double * 16),
        ("label_baseline", C.c_double * 2),
        ("outline_color", C.c_double * 4),
        ("label_color", C.c_double * 4),
        ("label_font_size", C.c_double),
        ("label_len", C.c_uint64),
    ]


_bound_lib = None
_fn_build = None


def _bind_native():
    global _bound_lib, _fn_build
    try:
        lib = native_textfield.library()
    except RuntimeError as exc:
        raise SnapMarkerNativeError(
            "required native UI snap-marker ABI 1 is unavailable"
        ) from exc
    if lib is _bound_lib and _fn_build is not None:
        return _fn_build
    try:
        abi = lib.narwhal_ui_snap_marker_abi
        abi.argtypes, abi.restype = [], C.c_uint32
        if int(abi()) != ABI_VERSION:
            raise SnapMarkerNativeError("narwhal_ui_snap_marker_abi mismatch")
        fn = lib.narwhal_ui_snap_marker_build
        fn.argtypes = [
            C.POINTER(_SnapMarkerInput),
            C.c_size_t,
            C.c_void_p,
            C.c_size_t,
            C.POINTER(_SnapMarkerOutput),
            C.c_size_t,
            C.c_void_p,
            C.c_size_t,
            C.POINTER(C.c_size_t),
        ]
        fn.restype = C.c_uint32
    except SnapMarkerNativeError:
        raise
    except (AttributeError, OSError) as exc:
        raise SnapMarkerNativeError(
            "narwhal_ui_core missing snap-marker ABI 1 exports"
        ) from exc
    _bound_lib = lib
    _fn_build = fn
    return fn


def build_snap_marker(
    pane: tuple[int, int],
    snap_pane: tuple[int, int] | None,
    projected_xy: tuple[float, float] | None,
    half_size: float,
    label: str | bytes,
    outline_color: tuple[float, float, float, float],
    label_color: tuple[float, float, float, float],
    label_font_size: float,
    label_font_id: int = 0,
    revision: int = 0,
) -> SnapMarkerSnapshot | None:
    """Build a snap marker snapshot via native/ui_core, or None when hidden.

    Fail-closed: raises SnapMarkerNativeError if narwhal_ui_core is missing,
    mismatched, or rejects invalid inputs. Never falls back to Python math.
    """
    fn = _bind_native()

    if isinstance(label, str):
        label_bytes = label.encode("utf-8")
    elif isinstance(label, (bytes, bytearray)):
        label_bytes = bytes(label)
    else:
        raise SnapMarkerNativeError("snap marker label must be str or bytes")

    label_len = len(label_bytes)
    if label_len > MAX_LABEL_BYTES or b"\x00" in label_bytes:
        raise SnapMarkerNativeError(
            f"snap marker label invalid or exceeds {MAX_LABEL_BYTES} bytes"
        )

    flags = 0
    if snap_pane is not None:
        flags |= FLAG_HAS_SNAP_PANE
        spx, spy = int(snap_pane[0]), int(snap_pane[1])
    else:
        spx, spy = 0, 0

    if projected_xy is not None:
        flags |= FLAG_HAS_PROJECTED_XY
        px, py = float(projected_xy[0]), float(projected_xy[1])
    else:
        px, py = 0.0, 0.0

    req = _SnapMarkerInput(
        int(pane[0]),
        int(pane[1]),
        spx,
        spy,
        px,
        py,
        float(half_size),
        (C.c_double * 4)(*(float(c) for c in outline_color)),
        (C.c_double * 4)(*(float(c) for c in label_color)),
        float(label_font_size),
        int(revision),
        int(label_font_id),
        flags,
        (C.c_uint32 * 2)(0, 0),
    )

    in_buf = C.create_string_buffer(label_bytes, label_len) if label_len > 0 else None
    out_cap = label_len
    out_buf = C.create_string_buffer(out_cap) if out_cap > 0 else None
    out = _SnapMarkerOutput()
    needed = C.c_size_t(0)

    status = int(
        fn(
            C.byref(req),
            C.sizeof(req),
            C.cast(in_buf, C.c_void_p) if in_buf is not None else None,
            label_len,
            C.byref(out),
            C.sizeof(out),
            C.cast(out_buf, C.c_void_p) if out_buf is not None else None,
            out_cap,
            C.byref(needed),
        )
    )
    if status != STATUS_OK:
        raise SnapMarkerNativeError(
            f"narwhal_ui_snap_marker_build failed (status={status})"
        )
    if not out.visible:
        return None

    ep_count = int(out.endpoint_count)
    if ep_count > MAX_ENDPOINT_COUNT:
        raise SnapMarkerNativeError(
            f"narwhal_ui_snap_marker_build returned invalid endpoint_count={ep_count}"
        )
    out_label_len = int(needed.value)
    if out_label_len > out_cap or out_label_len > MAX_LABEL_BYTES:
        raise SnapMarkerNativeError(
            f"narwhal_ui_snap_marker_build returned invalid label_len={out_label_len}"
        )

    flat_xy = tuple(float(out.endpoints[i]) for i in range(ep_count * 2))
    endpoints = tuple(
        (flat_xy[i], flat_xy[i + 1]) for i in range(0, ep_count * 2, 2)
    )
    decoded_label = (
        out_buf.raw[:out_label_len].decode("utf-8")
        if out_label_len > 0 and out_buf is not None
        else ""
    )
    return SnapMarkerSnapshot(
        endpoints=endpoints,
        flat_xy=flat_xy,
        label_baseline=(float(out.label_baseline[0]), float(out.label_baseline[1])),
        label=decoded_label,
        outline_color=tuple(float(out.outline_color[i]) for i in range(4)),
        label_color=tuple(float(out.label_color[i]) for i in range(4)),
        label_font_size=float(out.label_font_size),
        label_font_id=int(out.label_font_id),
        revision=int(out.revision),
    )
