"""Checked native metadata adapters; Python owns file/ABI orchestration only.

Width failures return None plus a recorded reason to the native-only host,
which raises explicitly. No caller may replay a Python width parser.
RGB nearest-color conversion also requires the native export.
"""
import ctypes
from functools import lru_cache
import math
import os
from pathlib import Path
import struct
import sys
import unicodedata

_MAX_INPUT = 1024 * 1024
_MAX_OUTPUT = 64 * 1024 * 1024
_STATUS = {}
_CALLS = {"rgb": 0, "widths": 0}
_LIBRARY_NAME = ("narwhal_pure_core.dll" if sys.platform == "win32" else
                 "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
                 "libnarwhal_pure_core.so")
_PACKAGED_LIBRARY = str(Path(__file__).resolve().parent / "native" / _LIBRARY_NAME)


@lru_cache(maxsize=4)
def _load(path):
    try:
        library = ctypes.CDLL(path)
        version = library.narwhal_pure_core_abi_version
        version.argtypes = []
        version.restype = ctypes.c_uint32
        if version() != 1:
            return None, None, None
    except (OSError, ValueError, AttributeError):
        return None, None, None
    try:
        rgb = library.narwhal_pure_core_rgb_to_aci
        rgb.argtypes = [ctypes.c_double] * 3
        rgb.restype = ctypes.c_uint32
    except AttributeError:
        rgb = None
    try:
        widths = library.narwhal_pure_core_printwidths
        widths.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_void_p,
                           ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
        widths.restype = ctypes.c_int32
    except AttributeError:
        widths = None
    return library, rgb, widths


@lru_cache(maxsize=4)
def _load_project_output_layer(path):
    try:
        library = ctypes.CDLL(path)
        version = library.narwhal_pure_core_abi_version
        version.argtypes = []
        version.restype = ctypes.c_uint32
        if version() != 1:
            return None
        fn = library.narwhal_pure_core_project_output_layer
        fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_uint8,
                       ctypes.c_int32, ctypes.POINTER(ctypes.c_int32)]
        fn.restype = ctypes.c_int32
        return fn
    except (OSError, ValueError, AttributeError):
        return None


def _bindings():
    return _load(os.environ.get("NARWHAL_PURE_CORE") or _PACKAGED_LIBRARY)


def status():
    return {"routes": dict(_STATUS), "calls": dict(_CALLS)}


_RGB_REQUIRED = "ACI nearest-colour conversion requires native export narwhal_pure_core_rgb_to_aci"


def _rgb_refused(reason):
    _STATUS["rgb"] = f"native required: {reason}"
    return RuntimeError(f"{_RGB_REQUIRED}: {reason}")


def rgb_to_aci(r, g, b):
    function = _bindings()[1]
    if function is None:
        raise _rgb_refused("export unavailable")
    try:
        value = function(r, g, b)
    except (OSError, ctypes.ArgumentError) as error:
        raise _rgb_refused("call failed") from error
    index = value & 255
    if not 1 <= index <= 9 or value not in (index, index | 256):
        raise _rgb_refused("invalid result")
    _CALLS["rgb"] += 1
    _STATUS["rgb"] = "native"
    return index, bool(value & 256)


def widths_from_text(text):
    if type(text) is not str:
        _STATUS["widths"] = "native required: non-exact string"
        return None
    if unicodedata.unidata_version != "15.1.0" and not text.isascii():
        _STATUS["widths"] = "native required: Unicode table version mismatch"
        return None
    try:
        data = text.encode("utf-8")
    except UnicodeEncodeError:
        _STATUS["widths"] = "native required: surrogate text"
        return None
    if len(data) > _MAX_INPUT:
        _STATUS["widths"] = "native required: native size bound"
        return None
    function = _bindings()[2]
    if function is None:
        _STATUS["widths"] = "native required: native export unavailable"
        return None
    capacity = min(_MAX_OUTPUT, max(64, len(data) * 64 + 64))
    output = ctypes.create_string_buffer(capacity)
    needed = ctypes.c_size_t()
    try:
        code = function(data, len(data), output, capacity, ctypes.byref(needed))
        if code != 0 or not 8 <= needed.value <= capacity:
            raise ValueError("native report refused or out of bounds")
        packed = ctypes.string_at(output, needed.value)
        count = struct.unpack_from("<I", packed)[0]
        if count > (len(packed) - 8) // 8:
            raise ValueError("width count out of bounds")
        widths = list(struct.unpack_from(f"<{count}d", packed, 4))
        previous = 0.0
        for width in widths:
            if not math.isfinite(width) or width <= previous:
                raise ValueError("invalid widths")
            previous = width
        offset = 4 + 8 * count
        count = struct.unpack_from("<I", packed, offset)[0]
        offset += 4
        if count > (len(packed) - offset) // 4:
            raise ValueError("warning count out of bounds")
        warnings = []
        for _ in range(count):
            size = struct.unpack_from("<I", packed, offset)[0]
            offset += 4
            if size > len(packed) - offset:
                raise ValueError("warning length out of bounds")
            warnings.append(packed[offset:offset + size].decode("utf-8"))
            offset += size
        if offset != len(packed):
            raise ValueError("trailing native report bytes")
    except (OSError, ValueError, UnicodeError, struct.error, ctypes.ArgumentError):
        _STATUS["widths"] = "native required: rejected native report"
        return None
    _CALLS["widths"] += 1
    _STATUS["widths"] = "native"
    return widths, warnings


_OUTPUT_LAYER_REQUIRED = (
    "Project OutputLayer resolution requires native export "
    "narwhal_pure_core_project_output_layer"
)


def resolve_project_output_layer(mode, input_layer=None):
    """Resolve `Project` `OutputLayer` (`Current` | `Input`) via Rust pure_core.

    Returns ``None`` when the projected object should land on the active current
    layer, or the non-negative ``int`` input layer index for ``Input``.
    Raises ``ValueError`` for excluded/invalid modes (`TargetObject` etc.) and
    ``RuntimeError`` if the required native export is unavailable or malformed.
    """
    if type(mode) is not str:
        raise ValueError(f"Project: OutputLayer must be Current or Input (got {mode!r})")
    try:
        data = mode.encode("utf-8")
    except UnicodeEncodeError as error:
        raise ValueError(f"Project: OutputLayer must be Current or Input (got {mode!r})") from error
    if len(data) > _MAX_INPUT:
        raise ValueError("Project: OutputLayer exceeds maximum size")
    if input_layer is None:
        has_input = 0
        layer_arg = 0
    else:
        if isinstance(input_layer, bool) or not isinstance(input_layer, int):
            raise ValueError(f"Project: invalid input layer index {input_layer!r}")
        if not -0x8000_0000 <= input_layer <= 0x7fff_ffff:
            raise ValueError(f"Project: input layer index out of range ({input_layer!r})")
        has_input = 1
        layer_arg = input_layer
    function = _load_project_output_layer(
        os.environ.get("NARWHAL_PURE_CORE") or _PACKAGED_LIBRARY)
    if function is None:
        _STATUS["project_output_layer"] = "native required: export unavailable"
        raise RuntimeError(f"{_OUTPUT_LAYER_REQUIRED}: export unavailable")
    out_layer = ctypes.c_int32(-999)
    try:
        code = function(data, len(data), has_input, layer_arg, ctypes.byref(out_layer))
    except (OSError, ctypes.ArgumentError) as error:
        _STATUS["project_output_layer"] = "native required: call failed"
        raise RuntimeError(f"{_OUTPUT_LAYER_REQUIRED}: call failed") from error
    if code == 1:
        _STATUS["project_output_layer"] = "native"
        raise ValueError(
            "Project: OutputLayer=TargetObject is not implemented yet "
            "(projection targets the active CPlane, so there is no target object)")
    if code == 2:
        _STATUS["project_output_layer"] = "native"
        if mode == "Input" and input_layer is not None and input_layer < 0:
            raise ValueError(f"Project: invalid input layer index {input_layer!r}")
        raise ValueError(f"Project: OutputLayer must be Current or Input (got {mode!r})")
    if code != 0:
        _STATUS["project_output_layer"] = f"native required: rejected ({code})"
        raise RuntimeError(f"{_OUTPUT_LAYER_REQUIRED}: rejected ({code})")
    resolved = int(out_layer.value)
    if resolved == -1:
        result = None
    elif resolved >= 0:
        result = resolved
    else:
        _STATUS["project_output_layer"] = "native required: invalid result"
        raise RuntimeError(f"{_OUTPUT_LAYER_REQUIRED}: invalid result")
    _CALLS["project_output_layer"] = _CALLS.get("project_output_layer", 0) + 1
    _STATUS["project_output_layer"] = "native"
    return result
