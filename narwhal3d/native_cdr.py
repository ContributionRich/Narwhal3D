"""Required checked Rust codec for Narwhal's declared CorelDRAW v15 vector subset.

``libnarwhal_cdr_core`` is a required runtime library. A missing, unloadable or
wrong-ABI library (or one lacking a required export) raises
:class:`CDRCoreUnavailable` by name; there is no Python reader or writer to fall
back to.
"""
from __future__ import annotations

import ctypes
import json
import math
import os
from pathlib import Path
import struct
import sys
import uuid

_ABI = 3
_REQUIRED_EXPORTS = (
    "narwhal_cdr_v15_riff", "narwhal_cdr_v15_package", "narwhal_cdr_v15_validate_package",
    "narwhal_cdr_v15_read", "narwhal_cdr_v15_read_error",
)
_library = None
_checked = False
_status = "not checked"


class CDRCoreUnavailable(RuntimeError):
    """The required native CDR core is missing, unloadable, stale or incomplete."""


class NativeCDRRefusal(ValueError):
    """The native reader refused the drawing; the message is the decoder's reason."""


def _names():
    if sys.platform.startswith("win"):
        return "narwhal_cdr_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_cdr_core.dylib"
    return "libnarwhal_cdr_core.so"


def _candidates():
    explicit = os.environ.get("NARWHAL_CDR_CORE")
    if explicit:
        # An explicit library is the only candidate: a missing override must
        # refuse, never silently load some other copy.
        yield Path(explicit)
        return
    root = Path(__file__).resolve().parents[1]
    name = _names()
    yield Path(__file__).resolve().parent / "native" / name
    yield root / "runtime" / ("windows-x86_64" if sys.platform.startswith("win")
                              else "linux-x86_64") / "bin" / name
    yield root / "artifacts" / "cdr-core" / ("windows-x86_64" if sys.platform.startswith("win")
                                               else "linux-x86_64") / name


def _load():
    global _library, _checked, _status
    if _checked:
        return _library
    _checked = True
    for path in _candidates():
        if not path.is_file():
            continue
        try:
            library = ctypes.CDLL(str(path))
            library.narwhal_cdr_abi_version.argtypes = []
            library.narwhal_cdr_abi_version.restype = ctypes.c_uint32
            if library.narwhal_cdr_abi_version() != _ABI:
                _status = f"wrong ABI at {path}"
                continue
            missing = [name for name in _REQUIRED_EXPORTS if not hasattr(library, name)]
            if missing:
                _status = f"{path} lacks required export {missing[0]}"
                continue
            function = library.narwhal_cdr_v15_riff
            function.argtypes = [
                ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
                ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
                ctypes.POINTER(ctypes.c_size_t),
            ]
            function.restype = ctypes.c_int32
            package_function = library.narwhal_cdr_v15_package
            package_function.argtypes = function.argtypes
            package_function.restype = ctypes.c_int32
            validate_package = library.narwhal_cdr_v15_validate_package
            validate_package.argtypes = [ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t]
            validate_package.restype = ctypes.c_int32
            for name in ("narwhal_cdr_v15_read", "narwhal_cdr_v15_read_error"):
                read_function = getattr(library, name)
                read_function.argtypes = [
                    ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_size_t),
                ]
                read_function.restype = ctypes.c_int32
            _library = library
            _status = f"ready: {path}"
            return library
        except (OSError, AttributeError, ValueError) as exc:
            _status = f"declined {path}: {exc}"
    if _status == "not checked":
        _status = "no library at " + ", ".join(str(path) for path in _candidates())
    return None


def reset_for_tests():
    global _library, _checked, _status
    _library = None
    _checked = False
    _status = "not checked"


def status():
    _load()
    return _status


def require():
    """Return the loaded library or raise :class:`CDRCoreUnavailable` by name."""
    library = _load()
    if library is None:
        raise CDRCoreUnavailable(
            f"required native CDR core libnarwhal_cdr_core is unavailable ({_status}); "
            "rebuild or reinstall matching native components")
    return library


def _valid_riff(data: bytes) -> bool:
    if (len(data) < 22 or data[:4] != b"RIFF" or data[8:12] != b"CDRF"
            or struct.unpack_from("<I", data, 4)[0] != len(data) - 8
            or data[12:16] != b"vrsn" or struct.unpack_from("<I", data, 16)[0] != 2
            or struct.unpack_from("<H", data, 20)[0] != 1500):
        return False
    pos, tags, list_kinds = 12, set(), set()
    while pos < len(data):
        if pos + 8 > len(data):
            return False
        tag = data[pos:pos + 4]
        length = struct.unpack_from("<I", data, pos + 4)[0]
        stop = pos + 8 + length
        if stop > len(data) or stop <= pos:
            return False
        tags.add(tag)
        if tag == b"LIST":
            if length < 4:
                return False
            list_kinds.add(data[pos + 8:pos + 12])
        pos = stop + (length & 1)
    uncompressed = {b"doc ", b"page"} <= list_kinds
    compressed = b"cmpr" in list_kinds and b"CPng" in data
    return pos == len(data) and {b"vrsn", b"LIST"} <= tags and (uncompressed or compressed)


def _finite_number(value):
    return (isinstance(value, (int, float)) and not isinstance(value, bool)
            and math.isfinite(value))


def _valid_drawing(value):
    if (not isinstance(value, dict) or value.get("version") != 1500
            or not _finite_number(value.get("width_mm")) or value["width_mm"] <= 0
            or not _finite_number(value.get("height_mm")) or value["height_mm"] <= 0
            or not isinstance(value.get("objects"), list) or not value["objects"]):
        return False
    for obj in value["objects"]:
        if (not isinstance(obj, dict) or not isinstance(obj.get("layer"), str)
                or not isinstance(obj.get("hairline"), bool)
                or not _finite_number(obj.get("width_mm")) or obj["width_mm"] < 0
                or not isinstance(obj.get("rgb"), list) or len(obj["rgb"]) != 3
                or any(not isinstance(channel, int) or isinstance(channel, bool)
                       or not 0 <= channel <= 255 for channel in obj["rgb"])
                or not isinstance(obj.get("paths"), list) or not obj["paths"]):
            return False
        for path in obj["paths"]:
            if (not isinstance(path, dict) or not isinstance(path.get("closed"), bool)
                    or not isinstance(path.get("beziers"), list)
                    or not path["beziers"]):
                return False
            for bezier in path["beziers"]:
                if (not isinstance(bezier, list) or len(bezier) != 4
                        or any(not isinstance(point, list) or len(point) != 2
                               or any(not _finite_number(axis) for axis in point)
                               for point in bezier)):
                    return False
    return True


def _read_call(function, riff, metadata):
    """Run one reader export through the caller-owned sizing protocol."""
    riff_source = (ctypes.c_uint8 * len(riff)).from_buffer_copy(riff)
    metadata_source = (ctypes.c_uint8 * len(metadata)).from_buffer_copy(metadata)
    required = ctypes.c_size_t()
    code = function(riff_source, len(riff), metadata_source, len(metadata),
                    None, 0, ctypes.byref(required))
    if code != 1:
        return code, None
    if required.value < 1 or required.value > 512 * 1024 * 1024:
        raise CDRCoreUnavailable(
            f"native CDR reader reported an invalid output size {required.value}")
    output = (ctypes.c_uint8 * required.value)()
    code = function(riff_source, len(riff), metadata_source, len(metadata),
                    output, len(output), ctypes.byref(required))
    if code != 0 or required.value != len(output):
        raise CDRCoreUnavailable(f"native CDR reader output protocol failed with code {code}")
    return 0, bytes(output)


def read_v15(riff: bytes, metadata: bytes):
    """Return the validated native drawing dictionary.

    Raises :class:`NativeCDRRefusal` with the decoder's own reason when the
    drawing is malformed or unsupported, and :class:`CDRCoreUnavailable` when
    the required library is absent or breaks its output contract.
    """
    library = require()
    if not isinstance(riff, bytes) or not isinstance(metadata, bytes):
        raise TypeError("CDR RIFF and metadata must be bytes")
    code, data = _read_call(library.narwhal_cdr_v15_read, riff, metadata)
    if code == 0:
        try:
            value = json.loads(data)
        except ValueError as exc:
            raise CDRCoreUnavailable("native CDR reader returned invalid JSON") from exc
        if not _valid_drawing(value):
            raise CDRCoreUnavailable("native CDR reader returned an invalid drawing")
        return value
    if code == -4:
        version = struct.unpack_from("<H", riff, 20)[0]
        raise NativeCDRRefusal(f"native CDR reader supports version 15, not {version}")
    if code == -3:
        raise NativeCDRRefusal("the CDR drawing exceeds the native reader output limit")
    if code == -2:
        error_code, message = _read_call(library.narwhal_cdr_v15_read_error, riff, metadata)
        if error_code == 0 and message:
            raise NativeCDRRefusal(message.decode("utf-8", "replace"))
        raise CDRCoreUnavailable(
            f"native CDR reader refused the drawing but reported no reason (code {error_code})")
    raise NativeCDRRefusal(f"native CDR reader rejected the input (code {code})")


def _request_packet(strokes, page_w_mm, page_h_mm, hairline=False, title=""):
    layers = []
    layer_names = []
    encoded_strokes = []
    try:
        for stroke in strokes:
            if not stroke.beziers:
                continue
            layer = str(stroke.layer or "Layer 1")
            if layer not in layer_names:
                layer_names.append(layer)
                layers.append({"name": layer, "guid_le": list(uuid.uuid4().bytes_le)})
            encoded_strokes.append({
                "beziers": stroke.beziers,
                "closed": bool(stroke.closed),
                "rgb": stroke.rgb,
                "width_mm": float(stroke.width_mm),
                "layer": layer,
            })
        return json.dumps({
            "page_w_mm": float(page_w_mm),
            "page_h_mm": float(page_h_mm),
            "hairline": bool(hairline),
            "title": str(title),
            "strokes": encoded_strokes,
            "layers": layers,
        }, separators=(",", ":"), allow_nan=False).encode("utf-8")
    except (MemoryError, OverflowError, TypeError, ValueError):
        return None


def _call_bytes(function, packet, minimum):
    if function is None or packet is None:
        return None
    try:
        source = (ctypes.c_uint8 * len(packet)).from_buffer_copy(packet)
        required = ctypes.c_size_t()
        code = function(source, len(packet), None, 0, ctypes.byref(required))
        if code != 1 or required.value < minimum or required.value > 512 * 1024 * 1024:
            return None
        output = (ctypes.c_uint8 * required.value)()
        code = function(source, len(packet), output, len(output), ctypes.byref(required))
        if code != 0 or required.value != len(output):
            return None
        return bytes(output)
    except (MemoryError, OverflowError, TypeError, ValueError, ctypes.ArgumentError):
        return None


def riff_v15(strokes, page_w_mm, page_h_mm, hairline=False):
    """Return the Rust-built compressed RIFF stream, or ``None`` for a refused request."""
    function = require().narwhal_cdr_v15_riff
    data = _call_bytes(function, _request_packet(
        strokes, page_w_mm, page_h_mm, hairline), 12)
    return data if data is not None and _valid_riff(data) else None


def package_v15(strokes, page_w_mm, page_h_mm, title="", hairline=False):
    """Return the complete Rust-built CorelDRAW v15 package, or ``None`` for a refused request."""
    library = require()
    function = library.narwhal_cdr_v15_package
    data = _call_bytes(function, _request_packet(
        strokes, page_w_mm, page_h_mm, hairline, title), 22)
    validator = library.narwhal_cdr_v15_validate_package
    if data is None:
        return None
    try:
        source = (ctypes.c_uint8 * len(data)).from_buffer_copy(data)
        return data if validator(source, len(data)) == 0 else None
    except (MemoryError, OverflowError, TypeError, ValueError, ctypes.ArgumentError):
        return None
