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
_CALLS = {"rgb": 0, "widths": 0, "user_text": 0}

ATTACH_ATTRIBUTES = 0
ATTACH_OBJECT = 1

KEY_ALLOWED = 0
KEY_EMPTY = 1
KEY_NUL_BYTE = 2
KEY_WHITESPACE_ONLY = 3
KEY_RESERVED_RECIPE = 4
KEY_RESERVED_MASTER = 5
KEY_RESERVED_IDENTITY = 6
_VALID_KEY_CLASSES = frozenset({
    KEY_ALLOWED, KEY_EMPTY, KEY_NUL_BYTE, KEY_WHITESPACE_ONLY,
    KEY_RESERVED_RECIPE, KEY_RESERVED_MASTER, KEY_RESERVED_IDENTITY,
})

FLAG_SDK_QUALIFIED = 1 << 0
FLAG_OBJECT_FOUND = 1 << 1
FLAG_OBJECT_LOCKED = 1 << 2
FLAG_PROXY_ONLY = 1 << 3
FLAG_REMOVING = 1 << 4
FLAG_HAS_EXISTING = 1 << 5
FLAG_SAME_VALUE = 1 << 6

DECISION_ALLOW_SET = 0
DECISION_ALLOW_REMOVE = 1
DECISION_NOOP_UNCHANGED = 2
DECISION_REFUSE_MISSING_OBJECT = 10
DECISION_REFUSE_LOCKED_OBJECT = 11
DECISION_REFUSE_EMPTY_KEY = 12
DECISION_REFUSE_NUL_KEY = 13
DECISION_REFUSE_WHITESPACE_KEY = 14
DECISION_REFUSE_RESERVED_RECIPE_KEY = 15
DECISION_REFUSE_RESERVED_MASTER_KEY = 16
DECISION_REFUSE_RESERVED_IDENTITY_KEY = 17
DECISION_REFUSE_PROXY_ONLY = 18
DECISION_REFUSE_SDK_UNQUALIFIED = 19
DECISION_REFUSE_INVALID_ATTACH_TARGET = 20
_VALID_DECISIONS = frozenset({
    DECISION_ALLOW_SET, DECISION_ALLOW_REMOVE, DECISION_NOOP_UNCHANGED,
    DECISION_REFUSE_MISSING_OBJECT, DECISION_REFUSE_LOCKED_OBJECT,
    DECISION_REFUSE_EMPTY_KEY, DECISION_REFUSE_NUL_KEY, DECISION_REFUSE_WHITESPACE_KEY,
    DECISION_REFUSE_RESERVED_RECIPE_KEY, DECISION_REFUSE_RESERVED_MASTER_KEY,
    DECISION_REFUSE_RESERVED_IDENTITY_KEY, DECISION_REFUSE_PROXY_ONLY,
    DECISION_REFUSE_SDK_UNQUALIFIED, DECISION_REFUSE_INVALID_ATTACH_TARGET,
})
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
@lru_cache(maxsize=4)
def _load_user_text_policy(path):
    try:
        library = ctypes.CDLL(path)
        core_abi = library.narwhal_pure_core_abi_version
        core_abi.argtypes = []
        core_abi.restype = ctypes.c_uint32
        policy_abi = library.narwhal_pure_core_user_text_policy_abi
        policy_abi.argtypes = []
        policy_abi.restype = ctypes.c_uint32
        if core_abi() != 1 or policy_abi() != 1:
            return None, None, None
        classify = library.narwhal_pure_core_classify_user_text_key
        classify.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
        classify.restype = ctypes.c_int32
        qualify = library.narwhal_pure_core_qualify_object_user_text
        qualify.argtypes = [ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p, ctypes.c_size_t]
        qualify.restype = ctypes.c_int32
        return library, classify, qualify
    except (OSError, ValueError, AttributeError):
        return None, None, None


def _user_text_bindings():
    return _load_user_text_policy(os.environ.get("NARWHAL_PURE_CORE") or _PACKAGED_LIBRARY)


_USER_TEXT_REQUIRED = (
    "Object user-text policy requires native exports "
    "narwhal_pure_core_classify_user_text_key / narwhal_pure_core_qualify_object_user_text"
)


def _user_text_refused(reason):
    _STATUS["user_text"] = f"native required: {reason}"
    return RuntimeError(f"{_USER_TEXT_REQUIRED}: {reason}")


def _encode_utf8_key(key):
    if not isinstance(key, str):
        raise _user_text_refused("non-string key")
    try:
        data = key.encode("utf-8", errors="strict")
    except UnicodeEncodeError as error:
        raise _user_text_refused("surrogate key") from error
    if len(data) > _MAX_INPUT:
        raise _user_text_refused("native size bound")
    buffer = ctypes.create_string_buffer(data, len(data)) if data else None
    return buffer, len(data)


def classify_user_text_key(key):
    """Classify a user-text key via the native Rust policy export (no Python fallback)."""
    function = _user_text_bindings()[1]
    if function is None:
        raise _user_text_refused("export unavailable")
    buffer, length = _encode_utf8_key(key)
    try:
        code = int(function(buffer, length))
    except (OSError, ctypes.ArgumentError) as error:
        raise _user_text_refused("call failed") from error
    if code not in _VALID_KEY_CLASSES:
        raise _user_text_refused("invalid key classification")
    _CALLS["user_text"] += 1
    _STATUS["user_text"] = "native"
    return code


def qualify_object_user_text(
    *,
    attach_to,
    key,
    sdk_qualified=False,
    object_found=False,
    object_locked=False,
    proxy_only=False,
    removing=False,
    has_existing=False,
    same_value=False,
):
    """Evaluate `SetUserText` attach policy via the native Rust policy export."""
    function = _user_text_bindings()[2]
    if function is None:
        raise _user_text_refused("export unavailable")
    buffer, length = _encode_utf8_key(key)
    flags = (
        (FLAG_SDK_QUALIFIED if sdk_qualified else 0)
        | (FLAG_OBJECT_FOUND if object_found else 0)
        | (FLAG_OBJECT_LOCKED if object_locked else 0)
        | (FLAG_PROXY_ONLY if proxy_only else 0)
        | (FLAG_REMOVING if removing else 0)
        | (FLAG_HAS_EXISTING if has_existing else 0)
        | (FLAG_SAME_VALUE if same_value else 0)
    )
    try:
        decision = int(function(int(attach_to), flags, buffer, length))
    except (OSError, ctypes.ArgumentError, TypeError, OverflowError) as error:
        raise _user_text_refused("call failed") from error
    if decision not in _VALID_DECISIONS:
        raise _user_text_refused("invalid policy decision")
    _CALLS["user_text"] += 1
    _STATUS["user_text"] = "native"
    return decision


def user_text_refusal_message(decision, *, key="", object_name=""):
    """Format an explicit named refusal message for a refused policy decision."""
    if decision in (DECISION_ALLOW_SET, DECISION_ALLOW_REMOVE, DECISION_NOOP_UNCHANGED):
        return None
    if decision == DECISION_REFUSE_MISSING_OBJECT:
        return f"SetUserText: no object named {object_name!r}"
    if decision == DECISION_REFUSE_LOCKED_OBJECT:
        return f"SetUserText: object {object_name!r} is locked"
    if decision == DECISION_REFUSE_EMPTY_KEY:
        return "SetUserText: a key is required"
    if decision == DECISION_REFUSE_NUL_KEY:
        return "SetUserText: key cannot contain a NUL byte"
    if decision == DECISION_REFUSE_WHITESPACE_KEY:
        return "SetUserText: a non-whitespace key is required"
    if decision == DECISION_REFUSE_RESERVED_RECIPE_KEY:
        return f"SetUserText: {key!r} is reserved for internal construction recipe metadata"
    if decision == DECISION_REFUSE_RESERVED_MASTER_KEY:
        return f"SetUserText: {key!r} is reserved for internal kernel master metadata"
    if decision == DECISION_REFUSE_RESERVED_IDENTITY_KEY:
        return f"SetUserText: {key!r} is reserved for internal object identity metadata"
    if decision == DECISION_REFUSE_PROXY_ONLY:
        return (f"SetUserText: {object_name!r} has a display proxy or analytic master; "
                "mutating proxy user text alone is refused")
    if decision == DECISION_REFUSE_SDK_UNQUALIFIED:
        return ("SetUserText: AttachTo=Object is not implemented yet "
                "(geometry metadata SDK probes unqualified)")
    if decision == DECISION_REFUSE_INVALID_ATTACH_TARGET:
        return "SetUserText: invalid AttachTo target"
    return f"SetUserText: refused by native metadata policy ({decision})"
