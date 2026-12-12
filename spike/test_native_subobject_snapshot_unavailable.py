#!/usr/bin/env python3
"""#827/PR #840 review regressions: honest library-only snapshot surface.

- ``LIBRARY_NAME`` is the whole platform filename, not ``LIB_NAMES[1]`` of a
  platform-selected string (which yielded one-character filenames).
- A configured-but-missing library is refused, and a stale library (garbage
  bytes, or a loadable library without the snapshot ABI symbol) is refused
  by ``load_library`` instead of silently falling back.
- The public native entry points are explicitly unavailable: they raise
  instead of returning a successful-looking packet computed in Python.
- The ``*_py`` twins compute real results: the tapered neighbour edge is
  ``z=[2,1,0]`` (not the full-translation mutant ``[2,2,2]``) and a
  nonempty snapshot input yields a nonempty packet.
"""
from __future__ import annotations

import os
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
    # Tuple indexing (the back-compat alias) yields whole filenames.
    assert all(len(name) > 1 for name in host.LIB_NAMES)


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
    test_stale_library_refused()
    test_public_native_entry_points_unavailable()
    test_python_twin_taper_and_nonempty_packet()
    print("PASS: native subobject snapshot is library-only/unavailable, "
          "stale libraries refused")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
