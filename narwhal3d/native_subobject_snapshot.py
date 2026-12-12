"""Library-only UI subobject snapshot model (#827) -- explicitly NOT a native adapter.

The Rust model in ``native/ui_core/src/ui_subobject_preview_snapshot.rs``
is a library-only foundation: it exports no bounded C ABI, so there is no
native function for this module to bind or call. Loading a
``libnarwhal_ui_core`` shared library therefore establishes *no* delegation,
and nothing here may be credited as native retirement of the Python twin in
``narwhal3d/ui.py`` (the ledger entry stays ``status=twin``,
``native_adapter=null``).

Consequently the public native entry points below are explicitly
unavailable: they raise :class:`NativeUnavailableError` instead of returning
a successful-looking result computed in Python. The production paint path
keeps using the authoritative Python bodies in ``narwhal3d/ui.py``.

Pure-Python twins are kept only under explicit ``*_py`` names so tests can
exercise the tapered-preview/highlight semantics without implying a native
call. ``_subobject_snapshot_py`` computes a real packet from its input (an
empty packet only for empty input); it is a Python twin, not evidence of a
native call.

Library discovery refuses missing/stale libraries instead of silently
falling back: a configured ``NARWHAL_UI_CORE_LIBRARY`` that is empty or does
not exist raises, and a library that fails to load or lacks the required
snapshot ABI symbol (:data:`REQUIRED_SYMBOLS`) raises
:class:`StaleLibraryError`. Unconfigured discovery considers only the exact
platform filename (:data:`LIBRARY_NAME`) -- never another platform's
filename, a versioned suffix, or a glob match.
"""
from __future__ import annotations

import ctypes as C
import math
import os
import platform
import sys
from pathlib import Path
from typing import Any, Optional, Sequence, Tuple

import narwhal3d.subobject as subobject

#: All platform library filenames. ``LIBRARY_NAME`` is the one actual
#: filename for this platform; discovery uses it verbatim and never indexes
#: a platform-selected string (the previous bug searched for a
#: one-character filename such as ``"i"``).
LIBRARY_NAMES = (
    "narwhal_ui_core.dll",
    "libnarwhal_ui_core.so",
    "libnarwhal_ui_core.dylib",
)

_LIBRARY_BY_PLATFORM = {
    "win32": "narwhal_ui_core.dll",
    "linux": "libnarwhal_ui_core.so",
    "darwin": "libnarwhal_ui_core.dylib",
}
#: Actual filename for this platform, or ``None`` on an unsupported platform.
LIBRARY_NAME: str | None = _LIBRARY_BY_PLATFORM.get(sys.platform)

#: Symbols a library must export before it can be treated as the snapshot
#: host library. No current ``libnarwhal_ui_core`` build exports these (the
#: Rust model has no FFI module yet), so any existing build is stale for
#: this feature and must be refused rather than silently credited.
REQUIRED_SYMBOLS = ("narwhal_ui_subobject_snapshot_abi",)


class NativeUnavailableError(RuntimeError):
    """The native snapshot is explicitly unavailable (library-only model)."""


class StaleLibraryError(NativeUnavailableError):
    """A configured/found library is unloadable or lacks the snapshot ABI."""


def _artifacts_dir() -> Path:
    """``artifacts/ui-core/<system>-<machine>`` (house layout, cf. native_ui_theme)."""
    system = {"win32": "windows", "darwin": "macos"}.get(sys.platform, sys.platform)
    raw_machine = platform.machine().lower()
    machine = {"amd64": "x86_64", "aarch64": "arm64"}.get(raw_machine, raw_machine)
    repo_root = Path(__file__).resolve().parents[1]
    return repo_root / "artifacts" / "ui-core" / f"{system}-{machine}"


def _find_library() -> Path | None:
    configured = os.environ.get("NARWHAL_UI_CORE_LIBRARY")
    if configured is not None:
        if not configured:
            raise NativeUnavailableError("empty NARWHAL_UI_CORE_LIBRARY path")
        p = Path(configured)
        if p.is_file():
            return p
        raise NativeUnavailableError(
            f"NARWHAL_UI_CORE_LIBRARY path does not exist: {p}"
        )

    if LIBRARY_NAME is None:
        return None
    # Exact platform filename only: no glob, no other-platform name, no
    # versioned suffix. A wrong-platform or stale-suffixed file in these
    # directories is simply not a candidate here; ``load_library`` then
    # reports the snapshot library as not found instead of crediting it.
    module_dir = Path(__file__).resolve().parent
    for candidate in (
        module_dir / "native" / LIBRARY_NAME,
        _artifacts_dir() / LIBRARY_NAME,
    ):
        if candidate.is_file():
            return candidate

    return None


def load_library(path: str | Path | None = None):
    """Load the ui-core library, refusing missing/stale libraries.

    Raises :class:`NativeUnavailableError` when no library is found and
    :class:`StaleLibraryError` when a found/configured library cannot be
    loaded or does not export :data:`REQUIRED_SYMBOLS`. Never silently
    substitutes a Python result for a failed native load.
    """
    p = Path(path) if path is not None else _find_library()
    if p is None:
        raise NativeUnavailableError(
            "libnarwhal_ui_core not found: the subobject snapshot Rust model "
            "is library-only and no bounded ABI is bound in this module"
        )
    if not p.is_file():
        raise NativeUnavailableError(f"library path does not exist: {p}")
    try:
        lib = C.CDLL(str(p))
    except OSError as exc:
        raise StaleLibraryError(
            f"refusing stale/unloadable library {p}: {exc}"
        ) from exc
    missing = [name for name in REQUIRED_SYMBOLS if not hasattr(lib, name)]
    if missing:
        raise StaleLibraryError(
            f"refusing stale library {p}: missing required subobject "
            f"snapshot ABI symbols {missing}"
        )
    return lib


# Internal alias kept for callers that used the private name.
_load_library = load_library


def native_available() -> bool:
    """True only if a library exporting the snapshot ABI actually loads."""
    try:
        load_library()
    except NativeUnavailableError:
        return False
    return True


def _unavailable(what: str) -> NativeUnavailableError:
    return NativeUnavailableError(
        f"native {what} is unavailable: the Rust subobject snapshot model "
        "is library-only (no bounded ABI is exported or bound here); use "
        "the Python twin in narwhal3d/ui.py"
    )


# ---------------------------------------------------------------------------
# Pure Python twins (explicitly *_py, never credited as native delegation)
# ---------------------------------------------------------------------------

def _brep_preview_wireframe_py(parts, part, vector):
    """Pure Python twin of the Rust tapered preview (mirrors ui.py)."""
    if not parts or not part:
        return []
    _name, kind, sub_id = part
    edges = list(parts.get("edges", ()))
    vertices = dict(parts.get("vertices", ()))
    all_points = list(vertices.values())
    if not all_points:
        all_points = [point for _eid, line in edges for point in line]
    if not all_points:
        return []
    span = max(max(p[axis] for p in all_points) - min(p[axis] for p in all_points)
               for axis in range(3))
    tolerance = max(1e-8, span * 1e-7)

    moved_points = []
    selected_edge = int(sub_id) if kind == subobject.EDGE else None
    if selected_edge is not None:
        selected_line = next((line for edge_id, line in edges
                              if int(edge_id) == selected_edge), ())
        if selected_line:
            moved_points = [selected_line[0], selected_line[-1]]
    elif kind == subobject.VERTEX and int(sub_id) in vertices:
        moved_points = [vertices[int(sub_id)]]
    elif kind == subobject.FACE:
        triangles = dict(parts.get("faces", ())).get(int(sub_id), ())
        moved_points = [point for triangle in triangles for point in triangle]

    def moved(point):
        return any(math.dist(point, candidate) <= tolerance for candidate in moved_points)

    delta = tuple(float(value) for value in vector)
    result = []
    for edge_id, source in edges:
        line = [tuple(float(value) for value in point) for point in source]
        if not line:
            continue
        if selected_edge == int(edge_id):
            weights = [1.0] * len(line)
        elif kind == subobject.FACE and moved(line[0]) and moved(line[-1]):
            weights = [1.0] * len(line)
        else:
            first, last = moved(line[0]), moved(line[-1])
            denominator = max(1, len(line) - 1)
            weights = [max((1.0 - i / denominator) if first else 0.0,
                           (i / denominator) if last else 0.0)
                       for i in range(len(line))]
        result.append([
            tuple(point[axis] + weights[i] * delta[axis] for axis in range(3))
            for i, point in enumerate(line)
        ])
    return result


def _subobject_highlight_keys_py(selected_keys, command_edge_keys, frozen_drag):
    """Pure Python twin of the highlight key union (mirrors ui.py).

    ``frozen_drag`` may be the gumball drag dict (``{"brep_part": part}``),
    a bare part tuple, or ``None``.
    """
    keys = set(selected_keys) | set(command_edge_keys)
    if frozen_drag is not None:
        brep_part = (
            frozen_drag.get("brep_part")
            if isinstance(frozen_drag, dict)
            else frozen_drag
        )
        if brep_part is not None:
            keys.add(tuple(brep_part))
    return keys


def _kind_of(key) -> str:
    kind = key[1]
    if isinstance(kind, str):
        lowered = kind.strip().lower()
        for name, constant in (
            ("vertex", subobject.VERTEX),
            ("edge", subobject.EDGE),
            ("face", subobject.FACE),
            ("segment", subobject.SEGMENT),
        ):
            if lowered == name:
                return constant
        return kind
    # Rust SubobjectKind declaration order: Vertex, Edge, Face.
    return {0: subobject.VERTEX, 1: subobject.EDGE, 2: subobject.FACE}.get(
        int(kind), kind
    )


def _normalise_parts(parts) -> dict:
    """Normalise the accepted ``parts`` shapes to ``{name: part_dict}``."""
    if not parts:
        return {}
    if isinstance(parts, dict):
        values_are_parts = bool(parts) and all(
            isinstance(v, dict) and {"edges", "vertices", "faces"} & set(v)
            for v in parts.values()
        )
        if values_are_parts:
            return dict(parts)
        return {"": parts}
    normalised: dict = {}
    for index, entry in enumerate(parts):
        if isinstance(entry, dict) and {"edges", "vertices", "faces"} & set(entry):
            name = entry.get("name", entry.get("id", index))
            normalised[name] = entry
        elif isinstance(entry, (tuple, list)) and len(entry) == 2:
            normalised[entry[0]] = entry[1]
    return normalised


def _project(projector, point):
    if projector is None:
        return (float(point[0]), float(point[1]))
    fn = projector
    if not callable(fn) and hasattr(projector, "project"):
        fn = projector.project
    result = fn(point)
    if result is None:
        return None
    return (float(result[0]), float(result[1]))


def _subobject_snapshot_py(parts, selected_keys, delta, projector, revision):
    """Pure Python twin packet construction (mirrors the Rust model/ui.py).

    Computes preview polylines/segments plus projected face/edge/vertex
    groups from ``selected_keys``. Nonempty input yields a nonempty packet;
    an empty packet is returned only for genuinely empty input. This is a
    Python twin for tests -- it is not a native call and must not be
    credited as one.
    """
    by_name = _normalise_parts(parts)
    keys = [tuple(k) for k in (selected_keys or ())]
    delta = tuple(float(v) for v in (delta or (0.0, 0.0, 0.0)))

    def part_for(key):
        if key[0] in by_name:
            return by_name[key[0]]
        if "" in by_name:
            return by_name[""]
        if len(by_name) == 1:
            return next(iter(by_name.values()))
        return None

    preview_polylines: list = []
    preview_segments: list = []
    if keys:
        preview_key = keys[0]
        part_dict = part_for(preview_key)
        if part_dict is not None:
            preview_polylines = _brep_preview_wireframe_py(
                part_dict, preview_key, delta
            )
            for line in preview_polylines:
                projected = [_project(projector, p) for p in line]
                for a, b in zip(projected, projected[1:]):
                    if a is not None and b is not None:
                        preview_segments.append((a, b))

    face_triangles: list = []
    edge_segments: list = []
    vertex_dots: list = []
    for key in keys:
        part_dict = part_for(key)
        if part_dict is None:
            continue
        kind = _kind_of(key)
        sub_id = int(key[2])
        if kind == subobject.FACE:
            triangles = dict(part_dict.get("faces", ())).get(sub_id, ())
            for triangle in triangles:
                corners = [_project(projector, p) for p in triangle]
                if None not in corners and len(corners) == 3:
                    face_triangles.append(tuple(corners))
        elif kind == subobject.EDGE:
            line = next(
                (ln for eid, ln in part_dict.get("edges", ())
                 if int(eid) == sub_id),
                (),
            )
            projected = [_project(projector, p) for p in line]
            for a, b in zip(projected, projected[1:]):
                if a is not None and b is not None:
                    edge_segments.append((a, b))
        elif kind == subobject.VERTEX:
            point = dict(part_dict.get("vertices", ())).get(sub_id)
            if point is not None:
                projected_point = _project(projector, point)
                if projected_point is not None:
                    vertex_dots.append(projected_point)

    return {
        "revision": revision,
        "preview_polylines": preview_polylines,
        "preview_segments": preview_segments,
        "face_triangles": face_triangles,
        "edge_segments": edge_segments,
        "vertex_dots": vertex_dots,
    }


# ---------------------------------------------------------------------------
# Public native entry points: explicitly unavailable (library-only model)
# ---------------------------------------------------------------------------

def brep_preview_wireframe(
    parts: Sequence[dict],
    part: Tuple[str, int, int],  # (name, kind, sub_id)
    vector: Tuple[float, float, float],
) -> list[list[tuple[float, float, float]]]:
    """Unavailable by design: no native ABI is bound (see module docstring)."""
    raise _unavailable("brep_preview_wireframe")


def subobject_highlight_keys(
    selected_keys: Sequence[Tuple[str, int, int]],
    command_edge_keys: Sequence[Tuple[str, int, int]],
    frozen_drag_part: Optional[Any] = None,
) -> set[Tuple[str, int, int]]:
    """Unavailable by design: no native ABI is bound (see module docstring)."""
    raise _unavailable("subobject_highlight_keys")


def subobject_snapshot(
    parts: Sequence[dict],
    selected_keys: Sequence[Tuple[str, int, int]],
    delta: Tuple[float, float, float],
    projector: Optional[Any] = None,
    revision: int = 7,
) -> dict:
    """Unavailable by design: no native ABI is bound (see module docstring)."""
    raise _unavailable("subobject_snapshot")
