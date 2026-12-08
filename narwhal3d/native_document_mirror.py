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

import atexit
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
        digest = admit(library, library.with_name("build.json"))
        if _MODULE in sys.modules:
            raise MirrorUnavailable("mirror was loaded outside the qualified boundary")
        loader = importlib.machinery.ExtensionFileLoader(_MODULE, str(library))
        spec = importlib.util.spec_from_file_location(_MODULE, library, loader=loader)
        module = importlib.util.module_from_spec(spec)
        try:
            loader.exec_module(module)
        except ImportError as exc:
            raise MirrorUnavailable(f"cannot load native document mirror: {library}") from exc
        _loaded.update(module=module, path=library, digest=digest)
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
    with _SHADOW_LOCK:
        out["shadow"] = dict(state.__dict__.get("shadow") or {})
    if state.mirror is not None:
        out["native"] = load().stats(state.mirror)
    return out


# ------------------------------------------------------------------ stage S2: save shadow
# Every rhino3dm save of a mirrored document is also written by the native writer, and the
# two files are compared with the mirror's own record compare: the canonical NWMRC01
# `records` stream of a native read of each, exactly as native/document_mirror/
# test_parity.py compares them. rhino3dm's file stays the one saved; the shadow reads only
# a copy of it taken before anything rewrites it (the preview), and a refusal or failure
# only produces a diagnostic.
#
# Main thread, inside model.file_names_written right after rhino3dm's Write: a private
# mirror is BUILT from the live document exactly as written -- file names in place and the
# revision history already stamped by that Write, so the native Write does not stamp it
# again (MEASURED: ONX_Model::Write stamps only a never-saved history) -- and the written
# bytes are copied. The native write, both native reads, the compare and the diagnostic
# run on one worker thread. MEASURED limit: every mirror call holds the GIL, so that work
# still takes interpreter time from the main thread (about one more write plus two reads)
# until the extension releases the GIL around its capsule-only calls. OURS: one job runs and at most one
# waits (a newer save replaces a waiting one: counted and logged); each job owns one
# scratch directory, removed when it ends and at exit; directories of dead processes are
# removed at the next capture.
SHADOW_RECORD_FORMAT = "narwhal-mirror-save-shadow-1"
_SHADOW_PREFIX = "narwhal-mirror-shadow-"
_SHADOW_MAX_RECORDS = 1000        # OURS: diagnostics kept; beyond, outcomes are only counted
_SHADOW_MAX_DIFFERENCES = 200     # OURS: differing records listed in one diagnostic
_SHADOW_LOCK = threading.Lock()
_shadow_wake = threading.Condition(_SHADOW_LOCK)
_shadow_queue: list = []          # the waiting job, if any
_shadow_running = [None]          # the job the worker holds
_shadow_thread = [None]
_shadow_pruned = [False]
_shadow_fault = None              # TEST ONLY: callable(native_path) run before the compare


def shadow_dir() -> Path:
    """Save-shadow diagnostics: <data dir>/mirror-shadow, the data dir being
    $NARWHAL3D_DATA_DIR or ~/.local/share/narwhal3d (as file_commands; a UI module)."""
    base = os.environ.get("NARWHAL3D_DATA_DIR") or os.path.join(os.path.expanduser("~"), ".local", "share", "narwhal3d")
    return Path(base) / "mirror-shadow"


def _shadow_count(state, key, value=None):
    with _SHADOW_LOCK:
        shadow = state.__dict__.setdefault("shadow", {})
        shadow[key] = shadow.get(key, 0) + 1 if value is None else value


def _remove(scratch):
    if scratch is not None:
        import shutil
        shutil.rmtree(scratch, ignore_errors=True)


def _prune_stale(root):
    """Scratch left by a process that no longer exists (killed mid-compare)."""
    for folder in Path(root).glob(_SHADOW_PREFIX + "*"):
        try:
            pid = int(folder.name[len(_SHADOW_PREFIX):].split("-", 1)[0])
            os.kill(pid, 0)
        except ProcessLookupError:
            _remove(folder)
        except (ValueError, OSError):
            pass


def shadow_save(model, path, version):
    """Capture one completed rhino3dm save of `path` for the native shadow. Never raises,
    never writes `path`. Call only while the document is exactly as written."""
    if not configured():
        return
    import tempfile
    import time
    began = time.perf_counter()
    state = _state(model)
    scratch = None
    try:
        if version != 8:
            _shadow_count(state, "skipped_version")    # the native writer writes version 8 only
            return
        module = load()
        if not _shadow_pruned[0]:
            _shadow_pruned[0] = True
            _prune_stale(tempfile.gettempdir())
        scratch = Path(tempfile.mkdtemp(prefix=f"{_SHADOW_PREFIX}{os.getpid()}-"))
        try:
            mirror = module.build(model.file)
        except Exception as exc:  # noqa: BLE001 -- a refusal is a finding, never a save failure
            _shadow_finish(state, scratch, "refused", "build", f"{type(exc).__name__}: {exc}")
            scratch = None
            return
        import shutil
        shutil.copyfile(os.fspath(path), scratch / "rhino3dm.3dm")
        with _SHADOW_LOCK:
            replaced = list(_shadow_queue)
            _shadow_queue[:] = [(state, module, mirror, scratch)]
            scratch = None                              # the job owns it now
            if _shadow_thread[0] is None or not _shadow_thread[0].is_alive():
                _shadow_thread[0] = threading.Thread(target=_shadow_worker, name="narwhal-mirror-shadow",
                                                     daemon=True)
                _shadow_thread[0].start()
            _shadow_wake.notify_all()
        _shadow_count(state, "captured")
        for old in replaced:
            _shadow_count(old[0], "superseded")
            print("[narwhal3d] native save shadow: a newer save replaced one not yet compared", file=sys.stderr)
            _remove(old[3])
    except Exception as exc:  # noqa: BLE001 -- the shadow never breaks the real save
        _shadow_finish(state, scratch, "failed", "capture", f"{type(exc).__name__}: {exc}")
    finally:
        _shadow_count(state, "capture_seconds", round(time.perf_counter() - began, 6))


def _shadow_worker():
    while True:
        with _SHADOW_LOCK:
            while not _shadow_queue:
                _shadow_wake.wait()
            job = _shadow_running[0] = _shadow_queue.pop(0)
        try:
            _shadow_compare(*job)
        finally:
            job = None
            with _SHADOW_LOCK:
                _shadow_running[0] = None
                _shadow_wake.notify_all()


def _shadow_compare(state, module, mirror, scratch):
    stage = "write"
    try:
        native, written = scratch / "native.3dm", scratch / "rhino3dm.3dm"
        module.write(mirror, str(native))
        if _shadow_fault is not None:
            _shadow_fault(str(native))
        stage = "read"
        native_doc, written_doc = module.read(str(native)), module.read(str(written))
        stage = "compare"
        if module.records(native_doc) == module.records(written_doc):
            _shadow_finish(state, scratch, "matched")
        else:
            _shadow_finish(state, scratch, "mismatch", stage, "native and rhino3dm record streams differ",
                           module.digests(native_doc), module.digests(written_doc))
    except Exception as exc:  # noqa: BLE001
        _shadow_finish(state, scratch, "refused", stage, f"{type(exc).__name__}: {exc}")


def _shadow_differences(native, written):
    """Differing records as (kind, id, digest per side), keyed by kind, id and occurrence."""
    def keyed(rows):
        out, seen = {}, {}
        for kind, rid, digest in rows:
            seen[(kind, rid)] = seen.get((kind, rid), 0) + 1
            out[(kind, rid, seen[(kind, rid)])] = digest
        return out
    a, b = keyed(native), keyed(written)
    return [{"kind": key[0], "id": key[1], "native": a.get(key), "rhino3dm": b.get(key)}
            for key in sorted(set(a) | set(b)) if a.get(key) != b.get(key)]


def _shadow_finish(state, scratch, outcome, stage=None, reason=None, native=None, written=None):
    """Count the outcome. Anything but a match is logged and written as ONE diagnostic file
    holding record kinds, ids and digests only (no names, paths or geometry)."""
    try:
        _shadow_count(state, outcome)
        if outcome == "matched":
            return
        import datetime
        import uuid
        now = datetime.datetime.now(datetime.timezone.utc)
        record = {"format": SHADOW_RECORD_FORMAT, "outcome": outcome, "stage": stage,
                  "reason": (reason or "")[:500], "time": now.isoformat(timespec="seconds"),
                  "mirror_library_sha256": _loaded.get("digest")}
        if native is not None:
            differences = _shadow_differences(native, written)
            record.update(records={"native": len(native), "rhino3dm": len(written)},
                          differences=differences[:_SHADOW_MAX_DIFFERENCES], differences_total=len(differences))
        folder = shadow_dir()
        folder.mkdir(parents=True, exist_ok=True)
        if sum(1 for _ in folder.glob("*.json")) >= _SHADOW_MAX_RECORDS:
            _shadow_count(state, "unrecorded")
            where = f"not recorded: {folder} already holds {_SHADOW_MAX_RECORDS} diagnostics"
        else:
            target = folder / f"{now.strftime('%Y%m%dT%H%M%SZ')}-{outcome}-{uuid.uuid4().hex[:8]}.json"
            partial = target.with_suffix(".partial")
            partial.write_text(json.dumps(record, indent=1, sort_keys=True) + "\n")
            os.replace(partial, target)
            _shadow_count(state, "last_record", str(target))
            where = f"recorded in {target}"
        print(f"[narwhal3d] NATIVE SAVE SHADOW {outcome.upper()} ({stage}): {record['reason']}; {where}",
              file=sys.stderr)
    except Exception as exc:  # noqa: BLE001 -- a diagnostic never raises into the app
        print(f"[narwhal3d] native save shadow {outcome}; diagnostic not written: {exc}", file=sys.stderr)
    finally:
        _remove(scratch)


def shadow_wait(timeout=None) -> bool:
    """True once every captured save has been compared (tests; exit)."""
    import time
    deadline = None if timeout is None else time.monotonic() + timeout
    with _SHADOW_LOCK:
        while _shadow_queue or _shadow_running[0] is not None:
            left = None if deadline is None else deadline - time.monotonic()
            if left is not None and left <= 0:
                return False
            _shadow_wake.wait(left)
    return True


def _shadow_exit():
    """At exit: let a running compare finish briefly, then drop the waiting job's scratch."""
    shadow_wait(5.0)
    with _SHADOW_LOCK:
        left, _shadow_queue[:] = list(_shadow_queue), []
    for job in left:
        _remove(job[3])


atexit.register(_shadow_exit)
