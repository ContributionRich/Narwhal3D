"""Read Wavefront OBJ (for Import). **No `bpy`, no rhino3dm.**

``read_obj`` is the companion reader for ``obj_writer``: a file written by one
reads back into the same 0-based ``(name, vertices, faces)`` meshes.

``read_obj(path) -> list[(name, vertices, faces)]``

* ``vertices`` is a list of ``(x, y, z)`` floats (a 4th ``w`` coordinate is
  read and ignored);
* ``faces`` is a list of index tuples, **0-based per mesh**, kept at whatever
  polygon degree the file had (a 5-sided face stays a 5-tuple -- we do not
  triangulate on import);
* a new mesh begins at each ``o`` (and ``g``) name; a file with no ``o``/``g``
  is one mesh named after the file (``model.obj`` -> ``model``).

Handled, per the spec: ``v x y z [w]``; ``f`` in the ``i``, ``i/t``, ``i//n``
and ``i/t/n`` forms (only the vertex index -- the first part before any ``/`` --
is used; texture / normal indices are dropped); NEGATIVE (relative) indices,
where ``-1`` is the last vertex defined so far; comments (``#``) and blank
lines; and ``\\`` line continuations (a line ending in a backslash joins the
next physical line).

Ignored (and **counted**, see :func:`ignored_kinds`), so a caller can see what
was skipped rather than have it vanish: ``vt``, ``vn``, ``vp``, ``s``,
``mtllib``, ``usemtl`` -- and any other non-geometry command. Counting them
all means nothing is silently dropped.

A face whose index does not resolve to a real vertex in the current mesh
raises ``ValueError`` **naming the line number** -- never a silent bad index.
"""
from __future__ import annotations

import ctypes
import os

# Error codes of native/pure_core/src/obj.rs (ERR_OBJ_*), with the host's wording.
_ERRORS = {
    -10: "face index {token!r} references a missing vertex",
    -11: "'v' needs three numeric x y z coordinates (at {token!r})",
    -12: "a face needs at least 3 vertices with integer indices (at {token!r})",
}
_TOKEN_CAP = 256
_error_fn = {"path": None, "fn": None}


def _native_obj():
    """The ``native_pure`` adapter module (package or spike file-path context)."""
    try:
        from . import native_pure as _mod  # production package context
        return _mod
    except ImportError:
        pass
    import importlib.util
    import sys
    _canon = "narwhal3d_native_pure"
    if _canon in sys.modules:
        return sys.modules[_canon]
    _path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "native_pure.py")
    _spec = importlib.util.spec_from_file_location(_canon, _path)
    _mod = importlib.util.module_from_spec(_spec)
    sys.modules[_canon] = _mod
    _spec.loader.exec_module(_mod)
    return _mod


def _located_error(native, data):
    """``(code, line, token)`` from Rust for an OBJ that did not decode.

    The Python parser twin is retired (ledger: obj-reader-diagnostics); Rust
    names the line, so the host never re-parses the file.
    """
    binding = native._binding()
    if binding is None:
        raise native.NativePureError(
            f"OBJ import requires the native pure-core decoder: {native.backend_status()}")
    path = binding[-1]
    if _error_fn["path"] != path:
        try:
            fn = ctypes.CDLL(str(path)).narwhal_pure_core_obj_decode_error
        except (AttributeError, OSError) as error:
            raise native.NativePureError(
                f"pure-core library lacks narwhal_pure_core_obj_decode_error: {path}") from error
        fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_int64),
                       ctypes.POINTER(ctypes.c_ubyte), ctypes.c_size_t,
                       ctypes.POINTER(ctypes.c_int64)]
        fn.restype = ctypes.c_int32
        _error_fn["path"], _error_fn["fn"] = path, fn
    line = ctypes.c_int64(0)
    token_len = ctypes.c_int64(0)
    token = (ctypes.c_ubyte * _TOKEN_CAP)()
    code = _error_fn["fn"](data, len(data), ctypes.byref(line), token, _TOKEN_CAP,
                           ctypes.byref(token_len))
    copied = max(0, min(int(token_len.value), _TOKEN_CAP))
    return int(code), int(line.value), bytes(token[:copied]).decode("latin-1")


# Diagnostic state from the most recent read_obj call, keyed by command name.
# Mirrors the bridge.last_occt_decline() convention: a pure reader still needs
# to say WHAT it skipped.
_last_ignored = {}


def ignored_kinds():
    """A copy of the ignored-command counts from the last :func:`read_obj` call."""
    return dict(_last_ignored)


def read_obj(path):
    """Read *path* as OBJ -> ``list[(name, vertices, faces)]`` (0-based faces).

    See the module docstring for the full contract. Raises ``ValueError``
    (naming the line number) on a face index that does not resolve to a real
    vertex, a non-integer face token, a short face, or a ``v`` with fewer than
    three numeric coordinates. Decoding is native only: a missing or stale
    library, or a malformed native reply, raises ``NativePureError`` by name.
    """
    file_base = os.path.basename(path)
    file_base = os.path.splitext(file_base)[0] or file_base

    # Reset the ignored-kind diagnostic at read entry so a clean second read
    # retains no stale kinds from a prior (dirtier) read.
    _last_ignored.clear()

    native = _native_obj()
    with open(path, "rb") as fh:
        raw_bytes = fh.read()
    decoded = native.decode_obj(raw_bytes, file_base)
    if decoded is not None:
        meshes, ignored = decoded
        _last_ignored.update(ignored)
        return meshes
    code, line, token = _located_error(native, raw_bytes)
    if code in _ERRORS:
        raise ValueError(f"line {line}: " + _ERRORS[code].format(token=token))
    raise native.NativePureError(
        f"native OBJ decode declined {os.path.basename(path)!r} "
        f"(code {code}; {native.backend_status()})")
