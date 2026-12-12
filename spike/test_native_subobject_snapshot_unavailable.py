#!/usr/bin/env python3
"""#827/PR #840 review regressions: honest library-only snapshot surface.

- ``LIBRARY_NAME`` is the whole platform filename, not an index into a
  platform-selected string (which yielded one-character filenames).
  Unconfigured discovery considers that exact filename only: a
  wrong-platform or versioned (``<name>.1``) file in the artifacts
  directory is not a candidate, while the exact name is.
- A configured-but-missing/empty library is refused, and a stale library
  (garbage bytes, or a loadable library without the snapshot ABI symbol) is
  refused by ``load_library`` instead of silently falling back.
- The public native entry points are explicitly unavailable: they raise
  instead of returning a successful-looking packet computed in Python.
- The ``*_py`` twins compute real results: the tapered neighbour edge is
  ``z=[2,1,0]`` (not the full-translation mutant ``[2,2,2]``) and a
  nonempty snapshot input yields a nonempty packet.
"""
from __future__ import annotations

import os
import platform
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from narwhal3d import native_subobject_snapshot as host  # noqa: E402
import narwhal3d.subobject as subobject  # noqa: E402


def _raises(exc_type, fn, *args, **kwargs):
    try:
        fn(*args, **kwargs)
    except exc_type:
        return
    raise AssertionError(f"{fn.__name__} did not raise {exc_type.__name__}")


def test_library_name_is_whole_filename():
    expected = {
        "win32": "narwhal_ui_core.dll",
        "linux": "libnarwhal_ui_core.so",
        "darwin": "libnarwhal_ui_core.dylib",
    }[sys.platform]
    assert host.LIBRARY_NAME == expected
    assert len(host.LIBRARY_NAME) > 1
    assert host.LIBRARY_NAME in host.LIBRARY_NAMES
    # The misleading string-index alias is gone, not redefined as a tuple.
    assert not hasattr(host, "LIB_NAMES")


def test_missing_configured_library_refused():
    with tempfile.TemporaryDirectory() as tmp:
        missing = Path(tmp) / host.LIBRARY_NAME
        os.environ["NARWHAL_UI_CORE_LIBRARY"] = str(missing)
        try:
            _raises(RuntimeError, host._find_library)
            _raises(host.NativeUnavailableError, host.load_library)
            assert host.native_available() is False
        finally:
            del os.environ["NARWHAL_UI_CORE_LIBRARY"]


def test_empty_configured_library_refused():
    saved = os.environ.get("NARWHAL_UI_CORE_LIBRARY")
    os.environ["NARWHAL_UI_CORE_LIBRARY"] = ""
    try:
        _raises(host.NativeUnavailableError, host._find_library)
        _raises(host.NativeUnavailableError, host.load_library)
        assert host.native_available() is False
    finally:
        if saved is None:
            del os.environ["NARWHAL_UI_CORE_LIBRARY"]
        else:
            os.environ["NARWHAL_UI_CORE_LIBRARY"] = saved


def _artifacts_platform_dir() -> Path:
    system = {"win32": "windows", "darwin": "macos"}.get(sys.platform, sys.platform)
    raw = platform.machine().lower()
    machine = {"amd64": "x86_64", "aarch64": "arm64"}.get(raw, raw)
    return ROOT / "artifacts" / "ui-core" / f"{system}-{machine}"


def test_discovery_uses_exact_platform_filename_only():
    packaged = ROOT / "narwhal3d" / "native" / host.LIBRARY_NAME
    if packaged.is_file():
        return  # Packaged build present: artifacts assertions would be shadowed.
    saved = os.environ.pop("NARWHAL_UI_CORE_LIBRARY", None)
    artifacts_dir = _artifacts_platform_dir()
    created_dirs = []
    directory = artifacts_dir
    while not directory.exists():
        created_dirs.append(directory)
        directory = directory.parent
    exact = artifacts_dir / host.LIBRARY_NAME
    wrong_platform = next(
        name for name in host.LIBRARY_NAMES if name != host.LIBRARY_NAME)
    stray = [
        artifacts_dir / wrong_platform,
        artifacts_dir / (host.LIBRARY_NAME + ".1"),
        artifacts_dir / ("stale-" + host.LIBRARY_NAME),
    ]
    try:
        artifacts_dir.mkdir(parents=True, exist_ok=True)
        for path in stray:
            path.write_bytes(b"not the platform snapshot library")
        assert host._find_library() is None, (
            "wrong-platform/versioned files must not be discovered")
        exact.write_bytes(b"not a shared library")
        assert host._find_library() == exact
        # The discovered garbage file is then refused as stale, not loaded.
        _raises(host.StaleLibraryError, host.load_library)
    finally:
        for path in [exact, *stray]:
            try:
                path.unlink()
            except FileNotFoundError:
                pass
        for directory in created_dirs:
            try:
                directory.rmdir()
            except OSError:
                pass
        if saved is not None:
            os.environ["NARWHAL_UI_CORE_LIBRARY"] = saved


def test_stale_library_refused():
    with tempfile.TemporaryDirectory() as tmp:
        stale = Path(tmp) / host.LIBRARY_NAME
        stale.write_bytes(b"not a shared library")
        _raises(host.StaleLibraryError, host.load_library, stale)

        # A loadable library without the snapshot ABI symbol is also stale.
        import ctypes.util

        libc_name = ctypes.util.find_library("c")
        libc = None
        for candidate in (libc_name, "/lib/x86_64-linux-gnu/libc.so.6",
                          "/usr/lib/libc.so.6", "/lib/libc.so.6"):
            if candidate and Path(candidate).is_file():
                libc = Path(candidate)
                break
        if libc is not None:
            _raises(host.StaleLibraryError, host.load_library, libc)


def test_public_native_entry_points_unavailable():
    parts = {"edges": [(10, [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)])],
             "vertices": {}, "faces": {}}
    part = ("Part", subobject.EDGE, 10)
    _raises(host.NativeUnavailableError,
            host.brep_preview_wireframe, parts, part, (0.0, 0.0, 2.0))
    _raises(host.NativeUnavailableError,
            host.subobject_highlight_keys, [part], [], None)
    _raises(host.NativeUnavailableError,
            host.subobject_snapshot, parts, [part], (0.0, 0.0, 2.0))


def test_python_twin_taper_and_nonempty_packet():
    parts = {
        "vertices": [],
        "edges": [
            (10, [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (2.0, 0.0, 0.0)]),
            (11, [(2.0, 0.0, 0.0), (3.0, 0.0, 0.0), (4.0, 0.0, 0.0)]),
            (12, [(5.0, 0.0, 0.0), (6.0, 0.0, 0.0)]),
        ],
        "faces": [(30, [[(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0)]])],
    }
    # `vertices` as list-of-pairs shape is also accepted by the twin.
    parts["vertices"] = [(7, (9.0, 9.0, 9.0))]

    lines = host._brep_preview_wireframe_py(
        parts, ("Part", subobject.EDGE, 10), (0.0, 0.0, 2.0))
    assert [p[2] for p in lines[1]] == [2.0, 1.0, 0.0]  # tapered neighbour

    keys = host._subobject_highlight_keys_py(
        [("Part", subobject.VERTEX, 7)],
        [("Part", subobject.EDGE, 10)],
        {"brep_part": ("Part", subobject.FACE, 30)},
    )
    assert keys == {
        ("Part", subobject.VERTEX, 7),
        ("Part", subobject.EDGE, 10),
        ("Part", subobject.FACE, 30),
    }

    selected = [
        ("Part", subobject.EDGE, 10),
        ("Part", subobject.FACE, 30),
        ("Part", subobject.VERTEX, 7),
    ]
    packet = host._subobject_snapshot_py(
        {"Part": parts}, selected, (0.0, 0.0, 2.0), None, 7)
    assert packet["revision"] == 7
    assert packet["preview_polylines"], "nonempty input must not packet-empty"
    assert packet["preview_segments"]
    assert packet["face_triangles"]
    assert packet["edge_segments"]
    assert packet["vertex_dots"] == [(9.0, 9.0)]

    empty = host._subobject_snapshot_py({}, [], (0.0, 0.0, 0.0), None, 7)
    assert empty["preview_polylines"] == [] and empty["vertex_dots"] == []


def main() -> int:
    test_library_name_is_whole_filename()
    test_missing_configured_library_refused()
    test_empty_configured_library_refused()
    test_discovery_uses_exact_platform_filename_only()
    test_stale_library_refused()
    test_public_native_entry_points_unavailable()
    test_python_twin_taper_and_nonempty_packet()
    print("PASS: native subobject snapshot is library-only/unavailable, "
          "stale libraries refused")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
