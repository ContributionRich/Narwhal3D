"""Shared declarative ctypes binding layer for the native UI/pure-core adapters.

Adapters declare their C structs and exports as tables (``struct``/``Binding``);
this module owns the single library loader per core, the ABI version gate, the
argtypes/restype application, and the one refusal-by-name path. There is no
Python fallback: a missing library, missing export or ABI mismatch raises the
adapter's own named error. Python stays only because ctypes host glue cannot
live in Rust; the computations behind every export are in ``native/``.
"""
from __future__ import annotations

import ctypes as C
import importlib
import importlib.util
import math
import os
from pathlib import Path
import re
import sys
import threading

U64_MAX = (1 << 64) - 1
SCALARS = {
    "f64": C.c_double, "u8": C.c_uint8, "u32": C.c_uint32, "u64": C.c_uint64,
    "i32": C.c_int32, "i64": C.c_int64, "usize": C.c_size_t, "ptr": C.c_void_p,
    "cstr": C.c_char_p,
}
_TOKEN = re.compile(r"(\*?)(\w+)(?:\[(\d+)\])?$")
_lock = threading.Lock()
_cdlls: dict[str, C.CDLL] = {}
_PACKAGED = Path(__file__).resolve().parent / "native"


def ctype(token: str, ns=None):
    """``f64``, ``*u8``, ``f64[4]`` or a struct name looked up in ``ns``."""
    m = _TOKEN.match(token)
    if m is None:
        raise ValueError(f"bad ctypes token {token!r}")
    star, name, count = m.groups()
    t = SCALARS.get(name) or (ns or {})[name]
    if count:
        t = t * int(count)
    return C.POINTER(t) if star else t


def struct(name: str, spec: str, ns=None):
    """Build a Structure from ``"x y:f64 flags:u32"``; untyped names share the next type."""
    fields, pending = [], []
    for tok in spec.split():
        field, _, typ = tok.partition(":")
        pending.append(field)
        if typ:
            t = ctype(typ, ns)
            fields += [(f, t) for f in pending]
            pending = []
    if pending:
        raise ValueError(f"{name}: fields without a type: {pending}")
    module = (ns or {}).get("__name__", __name__)
    return type(name, (C.Structure,), {"_fields_": fields, "__module__": module})


def apply(lib, table: dict, ns=None):
    """Apply ``{symbol: "restype: argtype ..."}`` to ``lib``; returns the functions."""
    fns = []
    for symbol, sig in table.items():
        ret, _, args = sig.partition(":")
        fn = getattr(lib, symbol)
        fn.argtypes = [ctype(a, ns) for a in args.split()]
        fn.restype = ctype(ret.strip(), ns)
        fns.append(fn)
    return fns


def sibling(name: str):
    """Import a ``narwhal3d`` sibling, also when the caller was loaded by file path."""
    if __package__:
        return importlib.import_module(f"{__package__}.{name}")
    key = f"_narwhal_{name}"
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, Path(__file__).with_name(f"{name}.py"))
        mod = importlib.util.module_from_spec(spec)
        sys.modules[key] = mod
        spec.loader.exec_module(mod)
    return sys.modules[key]


def ui_core():
    """The one shared ``narwhal_ui_core`` handle (loaded and editor-gated by native_textfield)."""
    return sibling("native_textfield").library()


def library_file(stem: str) -> str:
    if sys.platform == "win32":
        return f"{stem}.dll"
    return f"lib{stem}.dylib" if sys.platform == "darwin" else f"lib{stem}.so"


def pure_core_path(error, env: str = "NARWHAL_PURE_CORE") -> Path:
    """Configured or packaged pure-core path; an empty override is refused by name."""
    explicit = os.environ.get(env)
    if explicit == "":
        raise error(f"{env} is empty; refusing to fall back to the packaged library")
    if explicit is not None:
        return Path(explicit).expanduser()
    return _PACKAGED / library_file("narwhal_pure_core")


def pure_core(error, env: str = "NARWHAL_PURE_CORE"):
    """Return a loader for the pure-core CDLL, cached per resolved path."""
    def load():
        path = pure_core_path(error, env)
        key = str(path)
        with _lock:
            if key not in _cdlls:
                if not path.is_file():
                    raise OSError(f"library not found: {path}")
                _cdlls[key] = C.CDLL(key)
            return _cdlls[key]
    return load


class Binding:
    """One adapter's declared view of a native library: ABI gates plus export table.

    Calling the binding returns the configured library (cached per library
    handle). Every failure is re-raised as ``error`` with the adapter's message;
    ``fns`` holds the bound exports in table order.
    """

    def __init__(self, error, load, table: dict, *, abi=(), ns=None,
                 unavailable="{exc}", missing="{exc}",
                 mismatch="{symbol} mismatch: expected {want}, got {got}"):
        self.error, self.load, self.table, self.abi, self.ns = error, load, table, abi, ns
        self.unavailable, self.missing, self.mismatch = unavailable, missing, mismatch
        self.lib = None
        self.fns = ()

    def reset(self) -> None:
        self.lib, self.fns = None, ()

    cache_clear = reset

    def __call__(self):
        try:
            lib = self.load()
        except self.error:
            raise
        except Exception as exc:  # noqa: BLE001 - every loader failure is a named refusal
            raise self.error(self.unavailable.format(exc=exc)) from exc
        if lib is self.lib:
            return lib
        try:
            for symbol, want in self.abi:
                check = getattr(lib, symbol)
                check.argtypes, check.restype = [], C.c_uint32
                got = int(check())
                if got != want:
                    raise self.error(self.mismatch.format(symbol=symbol, want=want, got=got))
            fns = apply(lib, self.table, self.ns)
        except self.error:
            raise
        except Exception as exc:  # noqa: BLE001 - missing export / bad table is a named refusal
            raise self.error(self.missing.format(exc=exc)) from exc
        self.lib, self.fns = lib, tuple(fns)
        return lib


def u64(value, name: str, error=ValueError) -> int:
    if type(value) is not int or not 0 <= value <= U64_MAX:
        raise error(f"{name} must be an int in 0..2^64-1")
    return value


def finite(value, name: str, error=ValueError) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise error(f"{name} must be a finite number")
    val = float(value)
    if not math.isfinite(val):
        raise error(f"{name} must be finite")
    return val


def floats(values, count: int, name: str, error=ValueError):
    """Exactly ``count`` finite floats as a ``c_double`` array."""
    vals = tuple(float(v) for v in values)
    if len(vals) != count or not all(math.isfinite(v) for v in vals):
        raise error(f"{name} must be {count} finite floats")
    return (C.c_double * count)(*vals)


def bounded(value: int, limit: int, name: str, error=ValueError) -> int:
    if type(value) is not int or not 0 <= value <= limit:
        raise error(f"{name} must be an int in 0..{limit}")
    return value
