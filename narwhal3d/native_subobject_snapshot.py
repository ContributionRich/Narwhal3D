"""Thin fail-closed ctypes adapter for native/ui_core BRep preview ABI 1 (#827).

`preview_wireframe` is the host's prospective wireframe of one BRep part during a
Gumball subobject drag: `narwhal_ui_brep_preview_wireframe` computes it in Rust
(native/ui_core/src/ui_subobject_preview_snapshot.rs). Python only flattens the
part's display samples and unpacks the polylines; there is no Python computation
to fall back to. A missing library or ABI raises :class:`PreviewNativeError`, and
a refusal (a missing subobject, non-finite or duplicate geometry, a bound) raises
it by name.
"""
from __future__ import annotations

import ctypes as C

from . import native_textfield

ABI_VERSION = 1
_KINDS = {"Vertex": 0, "Edge": 1, "Face": 2}
_REFUSALS = {1: "invalid preview arguments", 2: "missing subobject",
             4: "invalid preview geometry", 5: "preview limit exceeded"}
_SHORT = 3

_U64P = C.POINTER(C.c_uint64)
_F64P = C.POINTER(C.c_double)
_bound = [None, None]


class PreviewNativeError(RuntimeError):
    """The native BRep preview ABI is unavailable or refused the part."""


def _function():
    try:
        lib = native_textfield.library()
    except RuntimeError as exc:
        raise PreviewNativeError("required native UI BRep preview ABI 1 is unavailable") from exc
    if _bound[0] is lib:
        return _bound[1]
    try:
        abi = lib.narwhal_ui_brep_preview_abi
        abi.argtypes, abi.restype = [], C.c_uint32
        if int(abi()) != ABI_VERSION:
            raise PreviewNativeError("narwhal_ui_brep_preview_abi mismatch")
        fn = lib.narwhal_ui_brep_preview_wireframe
    except AttributeError as exc:
        raise PreviewNativeError("narwhal_ui_core lacks BRep preview ABI 1") from exc
    fn.argtypes = ([_U64P, _F64P, C.c_size_t, _U64P, _U64P, C.c_size_t, _F64P, C.c_size_t,
                    _U64P, _U64P, C.c_size_t, _F64P, C.c_size_t, C.c_uint32, C.c_uint64,
                    _F64P, _F64P, C.c_size_t, _U64P, C.c_size_t, C.POINTER(C.c_size_t)])
    fn.restype = C.c_uint32
    _bound[:] = [lib, fn]
    return fn


def _array(kind, values):
    values = list(values)
    return (kind * max(1, len(values)))(*values)


def preview_wireframe(parts, part, vector):
    """Display-only prospective edge polylines for one translated BRep part:
    `parts` holds ``vertices`` ``(id, xyz)``, ``edges`` ``(id, [xyz...])`` and
    ``faces`` ``(id, [(a, b, c)...])``; `part` is ``(name, kind, index)``."""
    if not parts or not part:
        return []
    fn = _function()
    _name, kind, sub_id = part
    if kind not in _KINDS:
        raise PreviewNativeError(f"unknown subobject kind {kind!r}")
    delta = tuple(float(v) for v in vector)
    if len(delta) != 3:
        raise PreviewNativeError("preview delta must be XYZ")
    vertices = list(parts.get("vertices", ()))
    edges = list(parts.get("edges", ()))
    faces = list(parts.get("faces", ()))
    edge_offsets, total = [0], 0
    for _eid, line in edges:
        total += len(line)
        edge_offsets.append(total)
    face_offsets, triangles = [0], 0
    for _fid, tris in faces:
        triangles += len(tris)
        face_offsets.append(triangles)
    out_xyz = (C.c_double * max(1, 3 * total))()
    out_offsets = (C.c_uint64 * (len(edges) + 1))()
    lines = C.c_size_t()
    status = fn(
        _array(C.c_uint64, (int(i) for i, _p in vertices)),
        _array(C.c_double, (float(v) for _i, p in vertices for v in p)), len(vertices),
        _array(C.c_uint64, (int(i) for i, _l in edges)), _array(C.c_uint64, edge_offsets),
        len(edges), _array(C.c_double, (float(v) for _i, l in edges for p in l for v in p)),
        total, _array(C.c_uint64, (int(i) for i, _t in faces)),
        _array(C.c_uint64, face_offsets), len(faces),
        _array(C.c_double, (float(v) for _i, t in faces for tri in t for p in tri for v in p)),
        triangles, _KINDS[kind], int(sub_id),
        _array(C.c_double, delta), out_xyz, total,
        out_offsets, len(out_offsets), C.byref(lines))
    if status != 0:
        reason = "preview output buffer too small" if status == _SHORT else _REFUSALS.get(
            int(status), f"status {int(status)}")
        raise PreviewNativeError(f"native BRep preview refused: {reason}")
    flat = out_xyz
    return [[(flat[3 * k], flat[3 * k + 1], flat[3 * k + 2])
             for k in range(out_offsets[i], out_offsets[i + 1])]
            for i in range(lines.value)]
