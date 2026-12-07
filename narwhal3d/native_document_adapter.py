"""Opt-in loader for the native document adapter (#234 CREATE_POINT slice).

Python is necessary only to load the CPython extension and hand it rhino3dm's ORIGINAL
callables (`model.SDK_ORIGINALS`); the edit itself runs natively. OFF by default: the
adapter is used only when NARWHAL_DOCUMENT_ADAPTER names a built extension. It is not
staged into releases yet, and nothing here builds, searches scratch or falls back.
"""
from __future__ import annotations

import hashlib
import importlib.machinery
import importlib.util
import os
import threading
from pathlib import Path

ENV = "NARWHAL_DOCUMENT_ADAPTER"
_MODULE = "_narwhal_document_adapter"
# MEASURED: the pinned rhino3dm 8.35.0 cp313 host extension each platform's adapter was
# qualified against (manylinux x86_64 / win_amd64 wheels; the same values as
# native_document_observer._HOSTS). Any other platform is refused.
_HOSTS = {
    "linux-x86_64": "d5fed4447838a0645bfc82cf6ccc684e1c6ca6d4568533e044adf9754de169d4",
    "windows-x86_64": "1b59225812361ffd89e48eb1caf64a9f505aa1613da2058479b0b766fa976ce7",
}
# MEASURED (run_tests.sh mirror block): adapter contracts, fault builds and compiled mutations
# under the installer-made snapshot SDK (packaging/linux-x86_64-snapshot-sdk.json module).
# OURS: admitted only when the installer marker beside the imported SDK explicitly selects it,
# validated exactly as native_document_observer._selected_hosts does; never a stock fallback.
_SNAPSHOT_HOSTS = {"linux-x86_64": "6a6f8e6df1e62a1ff77275ba74b53a4113a55ed23e697404b8e1f29dbb1df98f"}
_LOCK = threading.Lock()
_loaded: dict[str, object] = {}


class AdapterUnavailable(RuntimeError):
    pass


def configured() -> bool:
    return bool(os.environ.get(ENV))


def _pinned_host(tag: str):
    """The host this adapter was qualified against for the explicitly selected SDK.

    No marker: the stock baseline. A valid snapshot marker: the snapshot pin only. A
    marker that does not validate is refused by name, never treated as stock.
    """
    from .native_document_observer import ObservationUnavailable, _selected_hosts

    try:
        selected = _selected_hosts(tag)
    except ObservationUnavailable as exc:
        raise AdapterUnavailable("explicit pinned SDK selection required") from exc
    snapshot = _SNAPSHOT_HOSTS.get(tag)
    if snapshot is not None and selected.get(tag) == snapshot:
        return snapshot
    return _HOSTS.get(tag)


def load(core_path: str):
    """Return the opened adapter bound to the already loaded application core."""
    explicit = os.environ.get(ENV)
    if not explicit:
        raise AdapterUnavailable("native document adapter is not enabled")
    with _LOCK:
        cached = _loaded.get("adapter")
        if cached is not None:
            if _loaded["key"] != (explicit, core_path):
                raise AdapterUnavailable("native document adapter already bound elsewhere")
            return _loaded["module"], cached
        # Imported here, not at module load: pure suites import commands with a stub
        # `rhino3dm` module, and the adapter is only ever needed once it is enabled.
        import rhino3dm._rhino3dm as host
        from .native_document_observer import _platform_tag

        pinned = _pinned_host(_platform_tag())
        if pinned is None:
            raise AdapterUnavailable("native document adapter is not qualified for this platform")
        with open(host.__file__, "rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != pinned:
                raise AdapterUnavailable("rhino3dm host is not the pinned qualified build")
        path = Path(explicit).resolve()
        loader = importlib.machinery.ExtensionFileLoader(_MODULE, str(path))
        spec = importlib.util.spec_from_file_location(_MODULE, path, loader=loader)
        if spec is None:
            raise AdapterUnavailable(f"cannot load native document adapter: {path}")
        try:
            # module_from_spec already dlopens the extension: a missing or unloadable
            # library raises ImportError there, before exec_module.
            module = importlib.util.module_from_spec(spec)
            loader.exec_module(module)
        except ImportError as exc:
            raise AdapterUnavailable(f"cannot load native document adapter: {path}") from exc
        from . import model
        if not model.SDK_ORIGINALS:
            raise AdapterUnavailable(
                f"rhino3dm original callables unavailable: {model.SDK_ORIGINALS_ERROR}")
        adapter = module.open(core_path, dict(model.SDK_ORIGINALS))
        _loaded.update(adapter=adapter, module=module, key=(explicit, core_path))
        return module, adapter
