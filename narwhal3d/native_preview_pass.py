"""Thin ctypes bridge to the Rust UI preview-pass consumer (#824).

Reuses the shared `narwhal_ui_core` library handle. All polyline flattening,
E/D/S stroke ordering, finite-coordinate validation, and layer-colour
classification live in Rust (`native/ui_core/src/ui_preview_pass_consumer.rs`).
Missing or ABI-mismatched native support fails closed with
`PreviewPassNativeError`; there is no Python fallback engine.
"""
from __future__ import annotations

import ctypes as C
import importlib.util
from pathlib import Path
import sys

if __package__:
    from . import native_textfield as _editor
else:
    _name = "_narwhal_native_textfield"
    if _name not in sys.modules:
        _spec = importlib.util.spec_from_file_location(_name, Path(__file__).with_name("native_textfield.py"))
        _mod = importlib.util.module_from_spec(_spec)
        sys.modules[_name] = _mod
        _spec.loader.exec_module(_mod)
    _editor = sys.modules[_name]

STATUS_OK = 0
STATUS_ERR_ARG = 1
STATUS_ERR_SHORT = 3

STROKE_EXACT = 0
STROKE_DYNAMIC = 1
STROKE_SECTION = 2

MAX_COMMAND_KIND_BYTES = 128
MAX_POLYLINES = 65_536
MAX_INPUT_POINTS = 1_048_576
MAX_OUTPUT_ENDPOINTS = 2_097_152


class PreviewPassNativeError(RuntimeError):
    """Raised when native preview-pass support is missing, incompatible, or fails."""


class _NarwhalPreviewColorInput(C.Structure):
    _fields_ = [
        ("theme_wire", C.c_double * 3),
        ("operation_color", C.c_double * 4),
        ("layer_rgb", C.c_uint8 * 3),
        ("has_layer_rgb", C.c_uint8),
        ("reserved", C.c_uint32),
    ]


class _NarwhalPreviewPolylineSpan(C.Structure):
    _fields_ = [
        ("kind", C.c_uint32),
        ("point_start", C.c_uint32),
        ("point_count", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class _NarwhalPreviewStrokeOut(C.Structure):
    _fields_ = [
        ("kind", C.c_uint32),
        ("endpoint_start", C.c_uint32),
        ("endpoint_count", C.c_uint32),
        ("reserved", C.c_uint32),
        ("color", C.c_double * 4),
        ("revision", C.c_uint64),
    ]


_bound = None


def library():
    global _bound
    try:
        lib = _editor.library()
    except Exception as exc:  # noqa: BLE001
        raise PreviewPassNativeError(f"narwhal_ui_core preview_pass unavailable: {exc}") from exc
    if _bound is lib:
        return lib
    try:
        lib.narwhal_ui_preview_pass_abi.argtypes = []
        lib.narwhal_ui_preview_pass_abi.restype = C.c_uint32
        abi = int(lib.narwhal_ui_preview_pass_abi())
        if abi != 1:
            raise PreviewPassNativeError(f"narwhal_ui_preview_pass_abi mismatch: expected 1, got {abi}")
        lib.narwhal_ui_preview_pass_color.argtypes = [
            C.c_void_p, C.c_size_t,
            C.POINTER(_NarwhalPreviewColorInput), C.c_size_t,
            C.POINTER(C.c_double), C.c_size_t,
        ]
        lib.narwhal_ui_preview_pass_color.restype = C.c_uint32
        lib.narwhal_ui_preview_pass_build.argtypes = [
            C.c_void_p, C.c_size_t,
            C.POINTER(_NarwhalPreviewColorInput), C.c_size_t,
            C.c_uint64,
            C.POINTER(_NarwhalPreviewPolylineSpan), C.c_size_t,
            C.POINTER(C.c_double), C.c_size_t,
            C.POINTER(_NarwhalPreviewStrokeOut), C.c_size_t, C.POINTER(C.c_size_t),
            C.POINTER(C.c_double), C.c_size_t, C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_preview_pass_build.restype = C.c_uint32
    except PreviewPassNativeError:
        raise
    except Exception as exc:  # noqa: BLE001
        raise PreviewPassNativeError(f"narwhal_ui_core missing preview_pass exports: {exc}") from exc
    _bound = lib
    return lib


def _encode_color_input(layer_rgb, theme_wire, operation_color) -> _NarwhalPreviewColorInput:
    if len(theme_wire) != 3 or len(operation_color) != 4:
        raise PreviewPassNativeError("theme_wire must have 3 channels and operation_color 4 channels")
    has_layer = 0
    rgb_bytes = (0, 0, 0)
    if layer_rgb is not None:
        if len(layer_rgb) < 3:
            raise PreviewPassNativeError("layer_rgb must have at least 3 channels")
        r, g, b = int(layer_rgb[0]), int(layer_rgb[1]), int(layer_rgb[2])
        if not (0 <= r <= 255 and 0 <= g <= 255 and 0 <= b <= 255):
            raise PreviewPassNativeError(f"layer_rgb channel out of u8 range: {(r, g, b)}")
        has_layer = 1
        rgb_bytes = (r, g, b)
    return _NarwhalPreviewColorInput(
        theme_wire=(C.c_double * 3)(float(theme_wire[0]), float(theme_wire[1]), float(theme_wire[2])),
        operation_color=(C.c_double * 4)(
            float(operation_color[0]), float(operation_color[1]),
            float(operation_color[2]), float(operation_color[3]),
        ),
        layer_rgb=(C.c_uint8 * 3)(rgb_bytes[0], rgb_bytes[1], rgb_bytes[2]),
        has_layer_rgb=has_layer,
        reserved=0,
    )


def preview_color(command_kind, layer_rgb, theme_wire, operation_color) -> tuple[float, float, float, float]:
    """Compute preview RGBA colour via Rust `narwhal_ui_preview_pass_color`."""
    lib = library()
    raw_cmd = str(command_kind or "").encode("utf-8")
    if len(raw_cmd) > MAX_COMMAND_KIND_BYTES:
        raise PreviewPassNativeError(f"command_kind exceeds {MAX_COMMAND_KIND_BYTES} bytes")
    cmd_buf = C.create_string_buffer(raw_cmd, len(raw_cmd)) if raw_cmd else None
    cmd_ptr = C.addressof(cmd_buf) if cmd_buf is not None else 0
    color_in = _encode_color_input(layer_rgb, theme_wire, operation_color)
    out_rgba = (C.c_double * 4)()
    st = int(lib.narwhal_ui_preview_pass_color(
        C.c_void_p(cmd_ptr), C.c_size_t(len(raw_cmd)),
        C.byref(color_in), C.c_size_t(C.sizeof(_NarwhalPreviewColorInput)),
        out_rgba, C.c_size_t(4),
    ))
    if st != STATUS_OK:
        raise PreviewPassNativeError(f"narwhal_ui_preview_pass_color failed (status={st})")
    return (float(out_rgba[0]), float(out_rgba[1]), float(out_rgba[2]), float(out_rgba[3]))


def build_preview_pass(
    exact_polylines,
    dynamic_polylines,
    section_polylines,
    command_kind,
    layer_rgb,
    theme_wire,
    operation_color,
    revision: int = 0,
):
    """Build ordered (kind, rgba, endpoints) strokes via Rust `narwhal_ui_preview_pass_build`."""
    lib = library()
    if revision < 0 or revision >= (1 << 64):
        raise PreviewPassNativeError(f"revision out of u64 range: {revision}")
    raw_cmd = str(command_kind or "").encode("utf-8")
    if len(raw_cmd) > MAX_COMMAND_KIND_BYTES:
        raise PreviewPassNativeError(f"command_kind exceeds {MAX_COMMAND_KIND_BYTES} bytes")
    color_in = _encode_color_input(layer_rgb, theme_wire, operation_color)

    spans_list = []
    flat_points = []
    point_cursor = 0
    est_endpoints = 0
    for kind, group in (
        (STROKE_EXACT, exact_polylines or ()),
        (STROKE_DYNAMIC, dynamic_polylines or ()),
        (STROKE_SECTION, section_polylines or ()),
    ):
        for poly in group:
            if len(spans_list) >= MAX_POLYLINES:
                raise PreviewPassNativeError(f"polyline count exceeds {MAX_POLYLINES}")
            pts = list(poly)
            n = len(pts)
            if point_cursor + n > MAX_INPUT_POINTS:
                raise PreviewPassNativeError(f"input point count exceeds {MAX_INPUT_POINTS}")
            spans_list.append((kind, point_cursor, n))
            for pt in pts:
                flat_points.append(float(pt[0]))
                flat_points.append(float(pt[1]))
                flat_points.append(float(pt[2]))
            point_cursor += n
            if n >= 2:
                est_endpoints += (n - 1) * 2
                if est_endpoints > MAX_OUTPUT_ENDPOINTS:
                    raise PreviewPassNativeError(f"output endpoint count exceeds {MAX_OUTPUT_ENDPOINTS}")

    span_count = len(spans_list)
    point_count = point_cursor
    cmd_buf = C.create_string_buffer(raw_cmd, len(raw_cmd)) if raw_cmd else None
    cmd_ptr = C.addressof(cmd_buf) if cmd_buf is not None else 0
    spans_arr = (_NarwhalPreviewPolylineSpan * span_count)(
        *(_NarwhalPreviewPolylineSpan(k, s, c, 0) for k, s, c in spans_list)
    ) if span_count else None
    points_arr = (C.c_double * (point_count * 3))(*flat_points) if point_count else None

    stroke_cap = span_count
    endpoint_cap = est_endpoints
    out_sc = C.c_size_t(0)
    out_ec = C.c_size_t(0)

    for _ in range(2):
        if stroke_cap > MAX_POLYLINES or endpoint_cap > MAX_OUTPUT_ENDPOINTS:
            raise PreviewPassNativeError("preview pass output exceeds native bounds")
        out_strokes = (_NarwhalPreviewStrokeOut * stroke_cap)() if stroke_cap else None
        out_endpoints = (C.c_double * (endpoint_cap * 3))() if endpoint_cap else None
        st = int(lib.narwhal_ui_preview_pass_build(
            C.c_void_p(cmd_ptr), C.c_size_t(len(raw_cmd)),
            C.byref(color_in), C.c_size_t(C.sizeof(_NarwhalPreviewColorInput)),
            C.c_uint64(revision),
            spans_arr, C.c_size_t(span_count),
            points_arr, C.c_size_t(point_count),
            out_strokes, C.c_size_t(stroke_cap), C.byref(out_sc),
            out_endpoints, C.c_size_t(endpoint_cap), C.byref(out_ec),
        ))
        if st == STATUS_OK:
            n_strokes = int(out_sc.value)
            n_endpoints = int(out_ec.value)
            if n_strokes > stroke_cap or n_endpoints > endpoint_cap:
                raise PreviewPassNativeError("native preview_pass returned out-of-range counts")
            result = []
            for i in range(n_strokes):
                s = out_strokes[i]
                es = int(s.endpoint_start)
                ec = int(s.endpoint_count)
                coords = [
                    (
                        float(out_endpoints[(es + k) * 3]),
                        float(out_endpoints[(es + k) * 3 + 1]),
                        float(out_endpoints[(es + k) * 3 + 2]),
                    )
                    for k in range(ec)
                ]
                rgba = (float(s.color[0]), float(s.color[1]), float(s.color[2]), float(s.color[3]))
                result.append((int(s.kind), rgba, coords))
            return result
        if st == STATUS_ERR_SHORT and (int(out_sc.value) > stroke_cap or int(out_ec.value) > endpoint_cap):
            stroke_cap = int(out_sc.value)
            endpoint_cap = int(out_ec.value)
            continue
        raise PreviewPassNativeError(f"narwhal_ui_preview_pass_build failed (status={st})")
    raise PreviewPassNativeError("narwhal_ui_preview_pass_build exceeded sizing retries")
