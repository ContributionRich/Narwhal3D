#!/usr/bin/env python3
"""#827/PR #840 review regressions: honest library-only snapshot surface.

- ``LIBRARY_NAME`` is the whole platform filename, not an index into a
  platform-selected string (which yielded one-character filenames).
  Discovery considers that exact filename only: a wrong-platform or
  versioned (``<name>.1``) file in the artifacts directory is not a
  candidate, while the exact name is. The fixture lives entirely in a
  private temporary tree injected through ``_find_library(search_dirs=...)``
  (authoritative over the ``NARWHAL_UI_CORE_LIBRARY`` override) so no real
  staged artifact is written or deleted, and a canary (plus the
  real artifacts tree) is asserted byte-identical afterwards.
- A configured-but-missing/empty library is refused, and a stale library
  (garbage bytes, or a loadable library without the snapshot ABI symbol) is
  refused by ``load_library`` instead of silently falling back.
- The public native entry points are explicitly unavailable: they raise
  instead of returning a successful-looking packet computed in Python.
- No Python computation twin is grown in the host module for this
  honestly unavailable Rust foundation; the existing UI implementation in
  ``narwhal3d/ui.py`` remains authoritative.
"""
from __future__ import annotations

import ctypes as C
import os
import subprocess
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
    saved = os.environ.get("NARWHAL_UI_CORE_LIBRARY")
    with tempfile.TemporaryDirectory() as tmp:
        missing = Path(tmp) / host.LIBRARY_NAME
        os.environ["NARWHAL_UI_CORE_LIBRARY"] = str(missing)
        try:
            _raises(RuntimeError, host._find_library)
            _raises(host.NativeUnavailableError, host.load_library)
            assert host.native_available() is False
        finally:
            if saved is None:
                del os.environ["NARWHAL_UI_CORE_LIBRARY"]
            else:
                os.environ["NARWHAL_UI_CORE_LIBRARY"] = saved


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


def _tree_bytes(root: Path) -> dict[str, bytes]:
    if not root.is_dir():
        return {}
    return {
        str(path.relative_to(root)): path.read_bytes()
        for path in sorted(root.rglob("*"))
        if path.is_file()
    }


def test_discovery_uses_exact_platform_filename_only():
    real_artifacts = host._artifacts_dir()
    real_before = _tree_bytes(real_artifacts)
    saved = os.environ.pop("NARWHAL_UI_CORE_LIBRARY", None)
    try:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            packaged_dir = root / "packaged-native"
            artifacts_dir = root / "artifacts" / "ui-core" / "test-platform"
            artifacts_dir.mkdir(parents=True)
            canary = artifacts_dir / "existing-stage-canary.bin"
            canary.write_bytes(b"pre-existing staged artifact")
            exact = artifacts_dir / host.LIBRARY_NAME
            wrong_platform = next(
                name for name in host.LIBRARY_NAMES if name != host.LIBRARY_NAME)
            stray = [
                artifacts_dir / wrong_platform,
                artifacts_dir / (host.LIBRARY_NAME + ".1"),
                artifacts_dir / ("stale-" + host.LIBRARY_NAME),
            ]
            for path in stray:
                path.write_bytes(b"not the platform snapshot library")
            # Point the environment override at an exact-name file elsewhere
            # in the private tree: injected discovery must ignore it (the
            # injected root is authoritative), never fall back to it.
            env_elsewhere = root / "elsewhere" / host.LIBRARY_NAME
            env_elsewhere.parent.mkdir(parents=True)
            env_elsewhere.write_bytes(b"env override must not be consulted")
            os.environ["NARWHAL_UI_CORE_LIBRARY"] = str(env_elsewhere)
            search_dirs = [packaged_dir, artifacts_dir]
            assert host._find_library(search_dirs) is None, (
                "wrong-platform/versioned files must not be discovered")
            exact.write_bytes(b"not a shared library")
            assert host._find_library(search_dirs) == exact
            # The discovered garbage file is refused as stale, not loaded,
            # whether addressed directly or through the injected root.
            _raises(host.StaleLibraryError, host.load_library, exact)
            _raises(host.StaleLibraryError, host.load_library,
                    None, search_dirs)
            assert env_elsewhere.read_bytes() == (
                b"env override must not be consulted")
            assert canary.read_bytes() == b"pre-existing staged artifact"
    finally:
        if saved is not None:
            os.environ["NARWHAL_UI_CORE_LIBRARY"] = saved
    assert _tree_bytes(real_artifacts) == real_before, (
        "discovery test must not write to real staged artifacts")


def test_stale_library_refused():
    with tempfile.TemporaryDirectory() as tmp:
        stale = Path(tmp) / host.LIBRARY_NAME
        stale.write_bytes(b"not a shared library")
        _raises(host.StaleLibraryError, host.load_library, stale)


def test_loadable_rust_fixture_missing_abi_refused():
    # Python is required here to exercise the actual ctypes consumer; Rust owns
    # the native fixture. A canary proves load success before symbol admission.
    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp) / "snapshot_missing_abi.rs"
        library = Path(tmp) / host.LIBRARY_NAME
        source.write_text(
            '#[no_mangle]\npub extern "C" fn snapshot_fixture_canary() -> u32 { 840 }\n',
            encoding="utf-8")
        subprocess.run(
            ["rustc", "--crate-name", "snapshot_missing_abi", "--crate-type", "cdylib",
             "--edition=2021", "-C", "panic=abort", str(source), "-o", str(library)],
            check=True, timeout=60, capture_output=True, text=True)
        probe = C.CDLL(str(library))
        probe.snapshot_fixture_canary.argtypes = []
        probe.snapshot_fixture_canary.restype = C.c_uint32
        assert probe.snapshot_fixture_canary() == 840
        assert all(not hasattr(probe, name) for name in host.REQUIRED_SYMBOLS)
        try:
            host.load_library(library)
        except host.StaleLibraryError as exc:
            assert "missing required subobject snapshot ABI symbols" in str(exc), str(exc)
            assert all(name in str(exc) for name in host.REQUIRED_SYMBOLS), str(exc)
            assert exc.__cause__ is None, "unloadable-library errors do not qualify symbol admission"
        else:
            raise AssertionError("loadable Rust fixture lacking snapshot ABI was accepted")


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


def main() -> int:
    test_library_name_is_whole_filename()
    test_missing_configured_library_refused()
    test_empty_configured_library_refused()
    test_discovery_uses_exact_platform_filename_only()
    test_stale_library_refused()
    test_loadable_rust_fixture_missing_abi_refused()
    test_public_native_entry_points_unavailable()
    print("PASS: native subobject snapshot is library-only/unavailable, "
          "stale libraries refused")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
