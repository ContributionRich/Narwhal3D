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

No Python twin is grown here: the authoritative implementation remains the
existing one in ``narwhal3d/ui.py`` until a real bounded native adapter is
qualified.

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
import os
import platform
import sys
from pathlib import Path
from typing import Any, Optional, Sequence, Tuple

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


def _find_library(search_dirs: Optional[Sequence[Path]] = None) -> Path | None:
    """Locate the ui-core library.

    ``search_dirs`` injects the directories searched for :data:`LIBRARY_NAME`
    (tests use a private temporary tree); by default the packaged native
    directory and the platform artifacts directory are searched. When
    directories are injected they are authoritative: the
    ``NARWHAL_UI_CORE_LIBRARY`` override is not consulted, so a private
    injected tree can never be bypassed by (or fall back to) a configured
    or real staged artifact path.
    """
    if search_dirs is None:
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
    directories = (
        (module_dir / "native", _artifacts_dir())
        if search_dirs is None
        else tuple(Path(directory) for directory in search_dirs)
    )
    for directory in directories:
        candidate = directory / LIBRARY_NAME
        if candidate.is_file():
            return candidate

    return None


def load_library(
    path: str | Path | None = None,
    search_dirs: Optional[Sequence[Path]] = None,
):
    """Load the ui-core library, refusing missing/stale libraries.

    Raises :class:`NativeUnavailableError` when no library is found and
    :class:`StaleLibraryError` when a found/configured library cannot be
    loaded or does not export :data:`REQUIRED_SYMBOLS`. Never silently
    substitutes a Python result for a failed native load. An explicit
    ``path`` wins; otherwise ``search_dirs`` (when given) is injected into
    :func:`_find_library` and is authoritative over the environment
    override and the real staged-artifact locations.
    """
    p = Path(path) if path is not None else _find_library(search_dirs)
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
