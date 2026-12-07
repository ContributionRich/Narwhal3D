"""Opt-in loader and publication hooks for the stage-1 native document mirror.

Why Python: the live document is a rhino3dm CPython ``File3dm`` and its publications
happen in Python-owned model code (Undo, registry snapshots, file replacement). This
module only admits the extension and forwards those events; building, digesting,
comparing and planning are native (native/document_mirror: C++ openNURBS glue + Rust).

OFF by default: active only when NARWHAL_DOCUMENT_MIRROR names a built extension whose
sibling ``build.json`` receipt (written by native/document_mirror/mutate.sh) qualifies it
for THIS source, the pinned rhino3dm host and this Python ABI. Nothing here builds,
searches scratch or falls back. rhino3dm stays the authority: a mirror failure never
breaks the user's edit; the mirror is dropped and the reason recorded (``status``).

No live side effect: document-level state is read through the read-only snapshot entry point
of the Narwhal-patched rhino3dm (rhino3dm_patches/document_snapshot.patch), never by its
mutating ``File3dm.Encode``. A stock rhino3dm is refused. MEASURED and tested; see
native/document_mirror/README.md.
"""
from __future__ import annotations

import hashlib
import importlib.machinery
import importlib.util
import json
import os
import platform
import sys
import threading
from pathlib import Path

ENV = "NARWHAL_DOCUMENT_MIRROR"
_MODULE = "_narwhal_document_mirror"
_RECEIPT_FORMAT = "narwhal-document-mirror-receipt-1"
# MEASURED: the Narwhal-patched rhino3dm 8.35.0 cp313 linux-x86_64 host extension
# (rhino3dm_patches/build_rhino3dm.sh with document_snapshot.patch; the stock wheel,
# d5fed444...69d4, exports no snapshot entry point). Other platforms are not qualified.
_HOSTS = {"linux-x86_64": "6a6f8e6df1e62a1ff77275ba74b53a4113a55ed23e697404b8e1f29dbb1df98f"}
_SOURCES = ("mirror.cpp", "src/lib.rs", "src/snapshot.rs", "Cargo.toml", "Cargo.lock")
_MIN_MUTANTS = 11
_LOCK = threading.Lock()
_loaded: dict[str, object] = {}


class MirrorUnavailable(RuntimeError):
    pass


def configured() -> bool:
    return bool(os.environ.get(ENV))


def _sha(path) -> str:
    with open(path, "rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def _platform_tag() -> str:
    machine = platform.machine().lower()
    return f"{sys.platform}-{'x86_64' if machine == 'amd64' else machine}"


def _host_path() -> str:
    import rhino3dm._rhino3dm as host
    return host.__file__


def source_hashes() -> dict[str, str]:
    root = Path(__file__).resolve().parents[1] / "native" / "document_mirror"
    return {name: _sha(root / name) for name in _SOURCES}


def admit(library, receipt) -> str:
    """Refuse before loading C++ unless the receipt qualifies this exact pair."""
    tag = _platform_tag()
    if tag not in _HOSTS:
        raise MirrorUnavailable(f"native document mirror is not qualified for {tag}")
    if _sha(_host_path()) != _HOSTS[tag]:
        raise MirrorUnavailable("rhino3dm host is not the pinned qualified build")
    try:
        evidence = json.loads(Path(receipt).read_text())
    except (OSError, ValueError) as exc:
        raise MirrorUnavailable(f"mirror qualification receipt unreadable: {receipt}") from exc
    digest = _sha(library)
    checks = evidence.get("checks") if isinstance(evidence, dict) else None
    mutants = checks.get("mutants") if isinstance(checks, dict) else None
    if (evidence.get("format") != _RECEIPT_FORMAT or evidence.get("platform") != tag
            or evidence.get("host_sha256") != _HOSTS[tag]
            or evidence.get("cache_tag") != sys.implementation.cache_tag
            or evidence.get("library_sha256") != digest):
        raise MirrorUnavailable("mirror library does not match its qualification receipt")
    if evidence.get("source_sha256") != source_hashes():
        raise MirrorUnavailable("mirror receipt was qualified for different sources")
    if (checks.get("cargo") != "GREEN" or checks.get("host") != "GREEN" or not isinstance(mutants, dict)
            or len(mutants) < _MIN_MUTANTS or set(mutants.values()) != {"RED"}):
        raise MirrorUnavailable("mirror receipt lacks GREEN controls and RED mutants")
    return digest


def load():
    """Return the admitted extension module (one per process)."""
    explicit = os.environ.get(ENV)
    if not explicit:
        raise MirrorUnavailable("native document mirror is not enabled")
    with _LOCK:
        library = Path(explicit).resolve()
        if "module" in _loaded:
            if _loaded["path"] != library:
                raise MirrorUnavailable("a different document mirror is already loaded")
            return _loaded["module"]
        admit(library, library.with_name("build.json"))
        if _MODULE in sys.modules:
            raise MirrorUnavailable("mirror was loaded outside the qualified boundary")
        loader = importlib.machinery.ExtensionFileLoader(_MODULE, str(library))
        spec = importlib.util.spec_from_file_location(_MODULE, library, loader=loader)
        module = importlib.util.module_from_spec(spec)
        try:
            loader.exec_module(module)
        except ImportError as exc:
            raise MirrorUnavailable(f"cannot load native document mirror: {library}") from exc
        _loaded.update(module=module, path=library)
        return module


class _State:
    """Per-model mirror bookkeeping. `mirror` is None whenever it is not trusted."""

    def __init__(self):
        self.mirror = None
        self.file = None
        self.serial = 0
        self.all = 0
        self.dropped = None                # why the mirror is absent (None while present)
        self.events = {}
        self.rebuilds = []                 # (event, report) of mismatch-driven rebuilds
        self.checks = {}                   # publish check kind -> count


def _state(model) -> _State:
    state = model.__dict__.get("_native_mirror")
    if state is None:
        state = model.__dict__["_native_mirror"] = _State()
    return state


def event(model, name):
    """One publication or file replacement. Never raises: failures drop the mirror."""
    state = _state(model)
    state.events[name] = state.events.get(name, 0) + 1
    from . import model as model_module
    serial, every, active = model_module.journal_state()
    try:
        module = load()
        file = model.file
        # "saved": rhino3dm's own save changed document state (a first save stamps the
        # revision history), so the document is re-read as a whole -- not a mismatch.
        if state.mirror is None or state.file is not file or name in ("new", "replaced", "backing_replaced", "saved"):
            state.mirror, state.file = None, None
            state.mirror, state.file = module.build(file), file
        else:
            if every != state.all or not active:
                changed = [str(o.Attributes.Id) for o in file.Objects]   # unknown extent
            else:
                changed = [oid for oid, _moved in model_module.journal_since(state.serial)]
            # A registry publication leaves the NWOBS01 witness it committed; it proves every
            # object without re-serializing the document. Consumed once, never reused stale.
            registry = model.__dict__.get("_object_registry")
            witness = getattr(registry, "last_witness", None) if name in ("snapshot", "restore", "rebuild") else None
            if registry is not None and hasattr(registry, "last_witness"):
                registry.last_witness = None
            result = module.publish(state.mirror, file, changed, witness=witness)
            state.checks[result["check"]] = state.checks.get(result["check"], 0) + 1
            if result["rebuilt"]:
                state.rebuilds.append((name, result["report"]))
        state.dropped = None
    except Exception as exc:  # noqa: BLE001 -- a mirror never breaks the user's edit
        state.mirror, state.file = None, None
        state.dropped = f"{name}: {type(exc).__name__}: {exc}"
    state.serial, state.all = serial, every


def verify(model):
    """None when the mirror equals the live document, else why not (never 'equal' when absent)."""
    state = _state(model)
    if state.mirror is None:
        return f"mirror unavailable: {state.dropped}"
    if state.file is not model.file:
        return "mirror belongs to a replaced File3dm"
    return load().verify(state.mirror, model.file)


def status(model) -> dict:
    state = _state(model)
    out = {"available": state.mirror is not None, "dropped": state.dropped,
           "events": dict(state.events), "rebuilds": list(state.rebuilds), "checks": dict(state.checks)}
    if state.mirror is not None:
        out["native"] = load().stats(state.mirror)
    return out
