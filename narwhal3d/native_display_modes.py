"""Required Rust-backed viewport display-mode policy and lookup adapter.

Python owns only marshalling via ctypes to ``narwhal_pure_core``, validating
the native reply, and formatting host strings. No Python fallback remains.
"""
from __future__ import annotations

import ctypes
from dataclasses import dataclass
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_MAX_INPUT = 4096

_OK = 0
_ERR_EMPTY = 1
_ERR_UNKNOWN = 2
_ERR_AMBIGUOUS = 3
_ERR_SHORT = 4

_CATALOG_COUNT = 10
_MODE_NAMES = (
    "Wireframe",
    "Shaded",
    "Rendered",
    "Ghosted",
    "X-Ray",
    "Diffuse",
    "Chrome",
    "Zebra",
    "Curvature",
    "Min Radius",
    "Technical",
    "Artistic",
    "Pen",
    "Arctic",
    "Raytraced",
    "Monochrome",
)
_SHADING_NAMES = (
    "WIREFRAME", "SOLID", "SOLID_LIT", "SOLID_GHOSTED", None,
    "DIAGNOSTIC_DIFFUSE", "DIAGNOSTIC_CHROME", "DIAGNOSTIC_ZEBRA",
    "DIAGNOSTIC_CURVATURE", "DIAGNOSTIC_MIN_RADIUS",
)
_DIAGNOSTIC_STYLES = ("DIFFUSE", "CHROME", "ZEBRA", "CURVATURE", "MIN_RADIUS")
_SENTINEL_U32 = 0xA5A55A5A
_SENTINEL_SIZE = 0xDEAD_BEEF

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeDisplayModesError(RuntimeError):
    """Required native display-mode support is missing, stale, or invalid."""


class _CDisplayModePolicy(ctypes.Structure):
    _fields_ = [
        ("mode_id", ctypes.c_uint32),
        ("shading_kind", ctypes.c_uint32),
        ("shortcut_ascii", ctypes.c_uint8),
        ("implemented", ctypes.c_uint8),
        ("show_xray", ctypes.c_uint8),
        ("show_wireframes", ctypes.c_uint8),
        ("lit", ctypes.c_uint8),
        ("_pad", ctypes.c_uint8 * 3),
        ("xray_alpha", ctypes.c_double),
        ("wireframe_threshold", ctypes.c_double),
        ("wireframe_opacity", ctypes.c_double),
    ]


class _CDiagnosticStyle(ctypes.Structure):
    _fields_ = [
        ("mode_id", ctypes.c_uint32),
        ("style", ctypes.c_uint32),
        ("_pad", ctypes.c_uint32 * 2),
        ("stripe_frequency", ctypes.c_double),
        ("curvature_scale", ctypes.c_double),
        ("ambient", ctypes.c_double),
        ("ramp_low", ctypes.c_double * 4),
        ("ramp_mid", ctypes.c_double * 4),
        ("ramp_high", ctypes.c_double * 4),
    ]


@dataclass(frozen=True)
class DisplayModePolicy:
    """Validated display-mode shading and overlay policy from Rust pure_core."""

    mode_id: int
    name: str
    shortcut: str
    implemented: bool
    shading: str | None
    show_xray: bool
    xray_alpha: float
    show_wireframes: bool
    wireframe_threshold: float
    wireframe_opacity: float
    lit: bool


@dataclass(frozen=True)
class DiagnosticStyle:
    """Shader parameters and color ramps for one diagnostic display mode."""

    mode_id: int
    style: int
    stripe_frequency: float
    curvature_scale: float
    ambient: float
    ramp_low: tuple[float, ...]
    ramp_mid: tuple[float, ...]
    ramp_high: tuple[float, ...]


def _library_name() -> str:
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeDisplayModesError(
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
        if not path.is_file():
            raise NativeDisplayModesError(
                f"Display-mode native library unavailable: {path}"
            )
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeDisplayModesError(
                    f"Display-mode native ABI mismatch: {path}"
                )
            count_fn = lib.narwhal_pure_core_display_mode_count
            count_fn.argtypes, count_fn.restype = [], ctypes.c_uint32

            policy_fn = lib.narwhal_pure_core_display_mode_policy
            policy_fn.argtypes = [ctypes.c_uint32, ctypes.POINTER(_CDisplayModePolicy)]
            policy_fn.restype = ctypes.c_int32

            catalog_fn = lib.narwhal_pure_core_display_mode_catalog
            catalog_fn.argtypes = [
                ctypes.POINTER(_CDisplayModePolicy),
                ctypes.c_size_t,
                ctypes.POINTER(ctypes.c_size_t),
            ]
            catalog_fn.restype = ctypes.c_int32

            lookup_fn = lib.narwhal_pure_core_display_mode_lookup
            lookup_fn.argtypes = [
                ctypes.c_char_p,
                ctypes.c_size_t,
                ctypes.POINTER(_CDisplayModePolicy),
                ctypes.POINTER(ctypes.c_uint32),
            ]
            lookup_fn.restype = ctypes.c_int32

            shortcut_fn = lib.narwhal_pure_core_display_mode_by_shortcut
            shortcut_fn.argtypes = [ctypes.c_uint8, ctypes.POINTER(_CDisplayModePolicy)]
            shortcut_fn.restype = ctypes.c_int32

            from_shading_fn = lib.narwhal_pure_core_display_mode_from_shading
            from_shading_fn.argtypes = [
                ctypes.c_char_p,
                ctypes.c_size_t,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_double,
                ctypes.POINTER(ctypes.c_uint32),
            ]
            from_shading_fn.restype = ctypes.c_int32

            diagnostic_style_fn = lib.narwhal_pure_core_display_mode_diagnostic_style
            diagnostic_style_fn.argtypes = [
                ctypes.c_uint32, ctypes.POINTER(_CDiagnosticStyle),
            ]
            diagnostic_style_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeDisplayModesError(
                f"Display-mode native exports unavailable in {path}: {exc}"
            ) from exc
        bundle = (
            lib,
            count_fn,
            policy_fn,
            catalog_fn,
            lookup_fn,
            shortcut_fn,
            from_shading_fn,
            diagnostic_style_fn,
        )
        _cache = (signature, bundle)
        return bundle


def _sentinel_policy() -> _CDisplayModePolicy:
    return _CDisplayModePolicy(
        mode_id=_SENTINEL_U32,
        shading_kind=_SENTINEL_U32,
        shortcut_ascii=0,
        implemented=255,
        show_xray=255,
        show_wireframes=255,
        lit=255,
        xray_alpha=float("nan"),
        wireframe_threshold=float("nan"),
        wireframe_opacity=float("nan"),
    )


def _decode_policy(raw: _CDisplayModePolicy) -> DisplayModePolicy:
    if raw.mode_id >= len(_MODE_NAMES) or raw.shading_kind >= len(_SHADING_NAMES):
        raise NativeDisplayModesError(
            f"invalid native display-mode IDs: mode={raw.mode_id}, shading={raw.shading_kind}"
        )
    if (raw.implemented not in (0, 1)
            or raw.show_xray not in (0, 1)
            or raw.show_wireframes not in (0, 1)
            or raw.lit not in (0, 1)
            or tuple(raw._pad) != (0, 0, 0)):
        raise NativeDisplayModesError("invalid native display-mode flags")
    if raw.shortcut_ascii != 0 and not (65 <= raw.shortcut_ascii <= 90):
        raise NativeDisplayModesError(
            f"invalid native shortcut ASCII: {raw.shortcut_ascii}"
        )
    for field_name, value in (
        ("xray_alpha", raw.xray_alpha),
        ("wireframe_threshold", raw.wireframe_threshold),
        ("wireframe_opacity", raw.wireframe_opacity),
    ):
        if not math.isfinite(value) or not (0.0 <= value <= 1.0):
            raise NativeDisplayModesError(
                f"invalid native display-mode {field_name}: {value!r}"
            )
    return DisplayModePolicy(
        mode_id=int(raw.mode_id),
        name=_MODE_NAMES[raw.mode_id],
        shortcut="" if raw.shortcut_ascii == 0 else chr(raw.shortcut_ascii),
        implemented=bool(raw.implemented),
        shading=_SHADING_NAMES[raw.shading_kind],
        show_xray=bool(raw.show_xray),
        xray_alpha=float(raw.xray_alpha),
        show_wireframes=bool(raw.show_wireframes),
        wireframe_threshold=float(raw.wireframe_threshold),
        wireframe_opacity=float(raw.wireframe_opacity),
        lit=bool(raw.lit),
    )


def _sentinel_style() -> _CDiagnosticStyle:
    return _CDiagnosticStyle(
        mode_id=_SENTINEL_U32,
        style=_SENTINEL_U32,
        stripe_frequency=float("nan"),
        curvature_scale=float("nan"),
        ambient=float("nan"),
        ramp_low=(ctypes.c_double * 4)(*([float("nan")] * 4)),
        ramp_mid=(ctypes.c_double * 4)(*([float("nan")] * 4)),
        ramp_high=(ctypes.c_double * 4)(*([float("nan")] * 4)),
    )


def _decode_style(raw: _CDiagnosticStyle) -> DiagnosticStyle:
    if raw.mode_id >= len(_MODE_NAMES) or raw.style >= len(_DIAGNOSTIC_STYLES):
        raise NativeDisplayModesError(
            f"invalid native diagnostic style IDs: mode={raw.mode_id}, style={raw.style}"
        )
    if tuple(raw._pad) != (0, 0):
        raise NativeDisplayModesError("invalid native diagnostic style padding")
    scalars = (
        ("stripe_frequency", raw.stripe_frequency, False),
        ("curvature_scale", raw.curvature_scale, False),
        ("ambient", raw.ambient, True),
    )
    for field_name, value, unit in scalars:
        if not math.isfinite(value) or value < 0.0 or (unit and value > 1.0):
            raise NativeDisplayModesError(
                f"invalid native diagnostic style {field_name}: {value!r}"
            )
    ramps = []
    for field_name, values in (
        ("ramp_low", raw.ramp_low),
        ("ramp_mid", raw.ramp_mid),
        ("ramp_high", raw.ramp_high),
    ):
        ramp = tuple(float(v) for v in values)
        if len(ramp) != 4 or any(not math.isfinite(v) or not 0.0 <= v <= 1.0 for v in ramp):
            raise NativeDisplayModesError(
                f"invalid native diagnostic style {field_name}: {ramp!r}"
            )
        ramps.append(ramp)
    return DiagnosticStyle(
        mode_id=int(raw.mode_id),
        style=int(raw.style),
        stripe_frequency=float(raw.stripe_frequency),
        curvature_scale=float(raw.curvature_scale),
        ambient=float(raw.ambient),
        ramp_low=ramps[0],
        ramp_mid=ramps[1],
        ramp_high=ramps[2],
    )


def diagnostic_style(mode_id: int) -> DiagnosticStyle | None:
    """Return Rust-owned shader parameters for a diagnostic mode, or None."""
    global _native_calls
    _, _, _, _, _, _, _, diagnostic_style_fn = _binding()
    out = _sentinel_style()
    rc = diagnostic_style_fn(int(mode_id), ctypes.byref(out))
    if rc == _ERR_UNKNOWN:
        _native_calls += 1
        return None
    if rc != _OK:
        raise NativeDisplayModesError(f"native diagnostic style lookup failed: rc={rc}")
    _native_calls += 1
    return _decode_style(out)


def catalog() -> tuple[DisplayModePolicy, ...]:
    """Return the complete canonical display-mode policy catalog from Rust."""
    global _native_calls
    _, _, _, catalog_fn, _, _, _, _ = _binding()
    written = ctypes.c_size_t(_SENTINEL_SIZE)
    rc = catalog_fn(None, 0, ctypes.byref(written))
    if rc != _ERR_SHORT or written.value != _CATALOG_COUNT:
        raise NativeDisplayModesError(
            f"unexpected native catalog size reply: rc={rc}, count={written.value}"
        )
    buf = (_CDisplayModePolicy * written.value)()
    written2 = ctypes.c_size_t(_SENTINEL_SIZE)
    rc2 = catalog_fn(buf, len(buf), ctypes.byref(written2))
    if rc2 != _OK or written2.value != _CATALOG_COUNT:
        raise NativeDisplayModesError(
            f"unexpected native catalog fill reply: rc={rc2}, count={written2.value}"
        )
    _native_calls += 1
    policies = tuple(_decode_policy(buf[i]) for i in range(written2.value))
    if any(not p.shortcut for p in policies):
        raise NativeDisplayModesError("catalog display mode missing shortcut")
    return policies


def lookup(text) -> tuple[DisplayModePolicy | None, str | None]:
    """Resolve user-typed display-mode text via Rust pure_core."""
    global _native_calls
    _, _, _, _, lookup_fn, _, _, _ = _binding()
    raw_text = "" if text is None else str(text)
    encoded = raw_text.encode("utf-8")
    if len(encoded) > _MAX_INPUT:
        return None, f"unknown display mode {text!r}"
    out = _sentinel_policy()
    mask = ctypes.c_uint32(_SENTINEL_U32)
    rc = lookup_fn(
        encoded if encoded else None,
        len(encoded),
        ctypes.byref(out),
        ctypes.byref(mask),
    )
    if rc == _OK:
        if mask.value != 0:
            raise NativeDisplayModesError("native lookup returned non-zero mask on OK")
        _native_calls += 1
        return _decode_policy(out), None
    if rc == _ERR_EMPTY:
        _native_calls += 1
        return None, "no display mode given"
    if rc == _ERR_UNKNOWN:
        _native_calls += 1
        return None, f"unknown display mode {text!r}"
    if rc == _ERR_AMBIGUOUS:
        if mask.value == 0 or (mask.value >> len(_MODE_NAMES)) != 0:
            raise NativeDisplayModesError(
                f"invalid native ambiguity mask: {mask.value:#x}"
            )
        hits = [name for idx, name in enumerate(_MODE_NAMES) if mask.value & (1 << idx)]
        if len(hits) < 2:
            raise NativeDisplayModesError("ambiguous reply with fewer than 2 hits")
        _native_calls += 1
        return None, f"{text!r} is ambiguous: " + ", ".join(hits)
    raise NativeDisplayModesError(f"native display-mode lookup failed: rc={rc}")


def by_shortcut(letter: str) -> DisplayModePolicy | None:
    """Resolve a single-character Ctrl+Alt shortcut letter via Rust pure_core."""
    global _native_calls
    if not isinstance(letter, str) or len(letter) != 1 or not letter.isascii():
        return None
    _, _, _, _, _, shortcut_fn, _, _ = _binding()
    out = _sentinel_policy()
    rc = shortcut_fn(ord(letter), ctypes.byref(out))
    if rc == _ERR_UNKNOWN:
        _native_calls += 1
        return None
    if rc != _OK:
        raise NativeDisplayModesError(f"native shortcut lookup failed: rc={rc}")
    _native_calls += 1
    return _decode_policy(out)


def from_shading(
    shading_type: str,
    *,
    lit: bool = False,
    show_xray: bool = False,
    xray_alpha: float = 1.0,
) -> str:
    """Classify Blender viewport shading state back to a canonical mode name."""
    global _native_calls
    _, _, _, _, _, _, from_shading_fn, _ = _binding()
    encoded = (shading_type or "").encode("utf-8")
    if len(encoded) > _MAX_INPUT:
        raise NativeDisplayModesError("shading_type exceeds ABI length limit")
    alpha = float(xray_alpha)
    if not math.isfinite(alpha):
        alpha = 1.0
    out_id = ctypes.c_uint32(_SENTINEL_U32)
    rc = from_shading_fn(
        encoded if encoded else None,
        len(encoded),
        1 if lit else 0,
        1 if show_xray else 0,
        ctypes.c_double(alpha),
        ctypes.byref(out_id),
    )
    if rc != _OK or out_id.value >= _CATALOG_COUNT:
        raise NativeDisplayModesError(
            f"native shading classification failed: rc={rc}, mode_id={out_id.value}"
        )
    _native_calls += 1
    return _MODE_NAMES[out_id.value]
