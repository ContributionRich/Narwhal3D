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
    out["shadow"] = shadow_status()
    if state.mirror is not None:
        out["native"] = load().stats(state.mirror)
    return out


# --------------------------------------------- stage S2 save shadow, stage S4 native writer
# Every save is also written by the native writer IN A SEPARATE PROCESS (mirror_job.py, run
# by converter_process: bounded time and memory, its own process group), from a copy of
# the file the save wrote, and the two files are compared record for record. MEASURED
# before 2026-12-08: the shadow built the mirror on the app's main thread and wrote, read
# and compared on an app thread, so a native fault would have taken the app down with it.
# Now the app only copies the saved file and waits for a report: a crash, hang or garbage
# from the native writer is an outcome in the local ledger, never an app failure, and the
# shadow never touches or delays the user's file (the job runs after the save's own write;
# the .narwhal save hands it over from its background half).
#
# S4 (`document_writer = native`, default rhino3dm): the same job, then rhino3dm reads the
# native file back and must see exactly what it saw in its own save; only then does the
# native file replace the staged one, before validation and the atomic pack. Anything
# else is a NAMED refusal, logged and shown as a save note, and that save is rhino3dm's.
#
# Settings: preferences `document_save_shadow` (default on, but only in the interactive
# application process; see _application_process) and `document_writer`; the environment
# overrides both (NARWHAL_DOCUMENT_SHADOW=0/1, NARWHAL_DOCUMENT_WRITER). The
# job needs a qualified mirror library ($NARWHAL_DOCUMENT_MIRROR, else the staged
# artifacts/document-mirror/<platform>/) and the snapshot rhino3dm it was qualified
# against ($NARWHAL_DOCUMENT_MIRROR_SDK, else that folder's sdk/, else this process's).
# Results stay local: <data dir>/mirror-shadow/ledger.tsv plus one diagnostic per
# mismatch (record kinds, tables, ids, field names, digests; never names or geometry).
# `narwhal-document-core shadow-summary|shadow-evaluate <that folder>` reads them.
SHADOW_ENV = "NARWHAL_DOCUMENT_SHADOW"
WRITER_ENV = "NARWHAL_DOCUMENT_WRITER"
SDK_ENV = "NARWHAL_DOCUMENT_MIRROR_SDK"
TIMEOUT_ENV = "NARWHAL_DOCUMENT_SHADOW_TIMEOUT"
STARTUP_MARKER_ENV = "NARWHAL3D_NATIVE_STARTUP"
STARTUP_PROTOCOL_ENV = "NARWHAL3D_STARTUP_PROTOCOL"
WRITERS = ("rhino3dm", "native")
_SHADOW_PREFIX = "narwhal-mirror-shadow-"
_JOB_TIMEOUT = 120.0              # OURS: seconds before a job is killed and counted timed_out
_JOB_MEMORY_MIB = 4096            # OURS: the job's address-space ceiling
_SHADOW_LOCK = threading.Lock()
_shadow_wake = threading.Condition(_SHADOW_LOCK)
_shadow_queue: list = []          # the waiting job, if any (a newer save replaces it)
_shadow_running = [None]
_shadow_thread = [None]
_shadow_pruned = [False]
_shadow_counts: dict = {}
_notices: list = []               # for the next save's notes (the app logs them)
_said = set()                     # once-per-process notices already given


def _preference(key, default):
    try:
        from . import preferences
        return preferences.get(key)
    except Exception:  # noqa: BLE001 -- no preferences (headless): the safe default
        return default


def _application_process() -> bool:
    """True only in the holder's interactive application process.

    Tests, probes, headless runs and every subprocess default the shadow OFF, so their
    saves never reach the local evidence ledger. All three must hold:
    * a GUI (not ``-b``) runtime process: excludes plain Python and background runs;
    * NARWHAL3D_NATIVE_STARTUP == "1:<this pid>": written natively by the runtime's own
      startup hook in this process before Python starts (docs/NATIVE_STARTUP.md); the pid
      makes it impossible to inherit;
    * NARWHAL3D_STARTUP_PROTOCOL == "1": set only by the native startup entry (the
      launcher and desktop entry), not by suites that start the runtime directly.
    """
    return (_interactive()
            and os.environ.get(STARTUP_MARKER_ENV) == f"1:{os.getpid()}"
            and os.environ.get(STARTUP_PROTOCOL_ENV) == "1")


def shadow_enabled() -> bool:
    value = os.environ.get(SHADOW_ENV)
    if value in ("0", "1"):
        return value == "1"
    if not _application_process():
        return False
    return _preference("document_save_shadow", True) is True


def writer() -> str:
    value = os.environ.get(WRITER_ENV) or _preference("document_writer", "rhino3dm")
    return value if value in WRITERS else "rhino3dm"


def shadow_dir() -> Path:
    """<data dir>/mirror-shadow, the data dir being $NARWHAL3D_DATA_DIR or
    ~/.local/share/narwhal3d (as file_commands; a UI module)."""
    base = os.environ.get("NARWHAL3D_DATA_DIR") or os.path.join(os.path.expanduser("~"), ".local", "share", "narwhal3d")
    return Path(base) / "mirror-shadow"


def staged_dir() -> Path:
    return Path(__file__).resolve().parents[1] / "artifacts" / "document-mirror" / _platform_tag()


def job_setup():
    """(library, sdk or None) for a job process; MirrorUnavailable names what is missing."""
    explicit = os.environ.get(ENV)
    library = Path(explicit) if explicit else staged_dir() / f"{_MODULE}.so"
    if not library.is_file() or not library.with_name("build.json").is_file():
        raise MirrorUnavailable(f"no qualified native document mirror at {library} (library + build.json)")
    sdk = os.environ.get(SDK_ENV) or (str(staged_dir() / "sdk") if (staged_dir() / "sdk").is_dir() else None)
    return str(library.resolve()), sdk


def shadow_status() -> dict:
    with _SHADOW_LOCK:
        return dict(_shadow_counts)


def _count(key, value=None):
    with _SHADOW_LOCK:
        _shadow_counts[key] = _shadow_counts.get(key, 0) + 1 if value is None else value


def _interactive() -> bool:
    bpy = sys.modules.get("bpy")
    return bool(bpy is not None and not getattr(getattr(bpy, "app", None), "background", True))


def _remove(scratch):
    if scratch is not None:
        import shutil
        shutil.rmtree(scratch, ignore_errors=True)


def _prune_stale(root):
    """Scratch left by a process that no longer exists (killed mid-job)."""
    for folder in Path(root).glob(_SHADOW_PREFIX + "*"):
        try:
            pid = int(folder.name[len(_SHADOW_PREFIX):].split("-", 1)[0])
            os.kill(pid, 0)
        except ProcessLookupError:
            _remove(folder)
        except (ValueError, OSError):
            pass


def _scratch(path):
    import shutil
    import tempfile
    if not _shadow_pruned[0]:
        _shadow_pruned[0] = True
        _prune_stale(tempfile.gettempdir())
    scratch = Path(tempfile.mkdtemp(prefix=f"{_SHADOW_PREFIX}{os.getpid()}-"))
    try:
        shutil.copyfile(os.fspath(path), scratch / "rhino3dm.3dm")
        # The native file is written FOR `path`: file references (textures, images) hold
        # paths relative to the archive's folder (mirror_job.py, mirror.cpp `write`).
        (scratch / "archive-path").write_text(os.path.abspath(os.fspath(path)), encoding="utf-8")
    except BaseException:
        _remove(scratch)
        raise
    return scratch


def _record(mode, outcome, stage=None, reason=None, report=None, seconds=None, scratch=None):
    """One ledger line per job (and per save not compared), written by the Rust ledger
    (`narwhal-document-core shadow-record`), which also diffs the job's record streams and
    writes a diagnostic for a mismatch. Never raises."""
    try:
        from . import native_document
        _count(outcome)
        folder = shadow_dir()
        args = [f"mode={mode}", f"outcome={outcome}", f"stage={stage or '-'}",
                f"interactive={1 if _interactive() else 0}", f"library={(report or {}).get('library') or '-'}",
                f"reason={reason or ''}"]
        if seconds is not None:
            args.append(f"seconds={seconds:.3f}")
        streams = [Path(scratch) / name for name in ("native.nwmrc", "rhino3dm.nwmrc")] if scratch else []
        if streams and all(path.is_file() for path in streams):
            args += [f"native={streams[0]}", f"rhino3dm={streams[1]}"]
        line = native_document._run(("shadow-record", str(folder), *args), timeout=120,
                                    feature="mirror-shadow-v1").rstrip("\n").split("\t")
        if len(line) == 14 and line[11] != "-":
            _count("last_record", str(folder / line[11]))
        if outcome not in ("matched", "written", "superseded"):
            print(f"[narwhal3d] NATIVE SAVE {mode.upper()} {outcome.upper()} ({stage}): {reason or ''}; "
                  f"ledger {folder / 'ledger.tsv'}", file=sys.stderr)
        if outcome in ("mismatch", "failed", "timed_out") and _interactive():
            with _SHADOW_LOCK:
                _notices.append(f"the native check of an earlier save reported {outcome.replace('_', ' ')}; "
                                f"details stay on this computer in {folder}")
    except Exception as exc:  # noqa: BLE001 -- a diagnostic never raises into the app
        print(f"[narwhal3d] native save {mode} {outcome}; ledger not written: {exc}", file=sys.stderr)


def _timeout() -> float:
    try:
        value = float(os.environ.get(TIMEOUT_ENV) or _JOB_TIMEOUT)
    except ValueError:
        value = _JOB_TIMEOUT
    return min(max(value, 1.0), 3600.0)


def _job_env(library, sdk):
    """The job's whole environment beyond converter_process's allow-list, taken when the
    save is captured (the job may start later)."""
    env = {ENV: library, "PYTHONNOUSERSITE": "1", TIMEOUT_ENV: str(_timeout())}
    if sdk:
        env["PYTHONPATH"] = sdk           # first on sys.path: the snapshot rhino3dm
    for name in ("NARWHAL_DOCUMENT_CORE", "NARWHAL_MIRROR_JOB_FAULT"):
        if os.environ.get(name):
            env[name] = os.environ[name]
    return env


def _run_job(mode, scratch, env):
    """Run mirror_job.py on `scratch` in a bounded process. Returns (outcome, stage, reason, report)."""
    from . import converter_process
    from .narwhal_document import _runtime_command
    env = dict(env, NARWHAL_MIRROR_JOB_MODE=mode)
    timeout = float(env[TIMEOUT_ENV])
    result = converter_process.run(_runtime_command("mirror_job.py", scratch), timeout=timeout,
                                   max_output=65536, memory_mib=_JOB_MEMORY_MIB, extra_env=env)
    try:
        stage = (scratch / "stage").read_text()[:40]
    except OSError:
        stage = "start"
    marker = next((line for line in reversed(result.stdout.splitlines())
                   if line.startswith("NARWHAL-MIRROR-JOB ")), None)
    report = None
    if marker is not None:
        try:
            report = json.loads(marker.split(" ", 1)[1])
        except ValueError:
            report = None
    if result.timed_out:
        return "timed_out", stage, f"the native job was stopped after {timeout:g} s", report or {}
    if not isinstance(report, dict) or report.get("outcome") not in (
            "matched", "mismatch", "refused", "unavailable", "written") or result.returncode != 0:
        why = result.error or f"the native job process ended with status {result.returncode} without a valid report"
        return "failed", stage, why, report if isinstance(report, dict) else {}
    return report["outcome"], report.get("stage"), report.get("reason"), report


def _say_once(key, text):
    if key not in _said and _interactive():
        _said.add(key)
        with _SHADOW_LOCK:
            _notices.append(text)


def take_notices() -> list:
    """Save notes waiting for the next save (the app logs them as "Save note: ...")."""
    with _SHADOW_LOCK:
        out, _notices[:] = list(_notices), []
    return out


def shadow_capture(path, version=8):
    """Queue one completed save of `path` for the out-of-process native shadow. Never raises,
    never writes `path`, never waits for the job: it only copies the file."""
    if not shadow_enabled():
        return
    import time
    began = time.perf_counter()
    scratch = None
    try:
        if version != 8:
            _record("shadow", "skipped_version", reason=f"version {version}: the native writer writes version 8")
            return
        try:
            library, sdk = job_setup()
        except MirrorUnavailable as exc:
            if "unavailable" not in _said:
                _said.add("unavailable")
                _record("shadow", "unavailable", "setup", str(exc))
            _count("unavailable_saves")
            return
        scratch = _scratch(path)
        with _SHADOW_LOCK:
            replaced = [job for job in _shadow_queue if job[2] == "shadow"]
            _shadow_queue[:] = [job for job in _shadow_queue if job[2] != "shadow"]
            _shadow_queue.append((scratch, _job_env(library, sdk), "shadow"))
            scratch = None                              # the job owns it now
            if _shadow_thread[0] is None or not _shadow_thread[0].is_alive():
                _shadow_thread[0] = threading.Thread(target=_shadow_worker, name="narwhal-mirror-shadow",
                                                     daemon=True)
                _shadow_thread[0].start()
            _shadow_wake.notify_all()
        _count("captured")
        _say_once("on", "native save check on: a native copy of each save is compared on this computer "
                        f"(nothing is uploaded; results in {shadow_dir()}). Turn it off with "
                        "document_save_shadow = false in the preferences file")
        for old in replaced:
            _record("shadow", "superseded", "queue", "a newer save replaced one not yet compared")
            _remove(old[0])
    except Exception as exc:  # noqa: BLE001 -- the shadow never breaks the real save
        _record("shadow", "failed", "capture", f"{type(exc).__name__}: {exc}")
    finally:
        _remove(scratch)
        _count("capture_seconds", round(time.perf_counter() - began, 6))


def _keep_after_failed_check(scratch, outcome, stage, reason):
    """A native file already in a save failed its check after the save: keep rhino3dm's
    own file of that save (the last good file) beside the ledger, and say so on the next
    save and on stderr -- never silently."""
    import shutil
    import time
    kept = shadow_dir() / "kept"
    target = None
    try:
        kept.mkdir(parents=True, exist_ok=True)
        target = kept / time.strftime("save-%Y%m%dT%H%M%SZ.3dm", time.gmtime())
        n = 1
        while target.exists():
            target = kept / f"{target.stem.split('.')[0]}-{n}.3dm"
            n += 1
        shutil.copyfile(Path(scratch) / "rhino3dm.3dm", target)
    except OSError as exc:
        target = f"(not kept: {exc})"
    warning = (f"the native document writer's check of an earlier save reported {outcome.replace('_', ' ')} "
            f"at {stage}; rhino3dm's own copy of that save was kept as {target}. "
               "Set document_writer = rhino3dm to stop using the native writer")
    with _SHADOW_LOCK:
        _notices.append(warning)
    print(f"[narwhal3d] NATIVE SAVE CHECK FAILED: {warning} ({reason or ''})", file=sys.stderr)


def _shadow_worker():
    import time
    while True:
        with _SHADOW_LOCK:
            while not _shadow_queue:
                _shadow_wake.wait()
            job = _shadow_running[0] = _shadow_queue.pop(0)
        began = time.perf_counter()
        scratch, env, mode = job
        ledger_mode = "write" if mode == "verify" else "shadow"
        try:
            outcome, stage, reason, report = _run_job(mode, scratch, env)
            if mode == "verify" and outcome != "written":
                _keep_after_failed_check(scratch, outcome, stage, reason)
            _record(ledger_mode, outcome, stage, reason, report, time.perf_counter() - began, scratch)
        except Exception as exc:  # noqa: BLE001
            if mode == "verify":
                _keep_after_failed_check(scratch, "failed", "launch", f"{type(exc).__name__}: {exc}")
            _record(ledger_mode, "failed", "launch", f"{type(exc).__name__}: {exc}")
        finally:
            _remove(job[0])
            with _SHADOW_LOCK:
                _shadow_running[0] = None
                _shadow_wake.notify_all()


def native_write(document):
    """S4: replace the staged rhino3dm `document` (version 8) with the native writer's file.
    Blocking: the native writer writes the document it reads from rhino3dm's file and the
    counts are read back; the save then uses the native file. After the save, a queued
    `verify` job makes the full record compare and the rhino3dm read-back; a failure keeps
    rhino3dm's file of that save and is reported (`_keep_after_failed_check`). Returns
    None when the native file replaced `document`, else the named refusal (the save then
    keeps rhino3dm's file)."""
    import hashlib
    import time
    began = time.perf_counter()
    scratch = None
    try:
        library, sdk = job_setup()
        scratch = _scratch(document)
        env = _job_env(library, sdk)
        outcome, stage, reason, report = _run_job("write", scratch, env)
        if outcome == "written":
            native = Path(document).with_name(Path(document).name + ".native")
            import shutil
            shutil.copyfile(scratch / "native.3dm", native)
            with open(native, "rb") as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            if digest != report.get("sha256"):
                native.unlink()
                outcome, stage, reason = "refused", "handover", "the native file changed after it was written"
            else:
                os.replace(native, document)
                with _SHADOW_LOCK:            # verified after the save, never superseded
                    _shadow_queue.append((scratch, env, "verify"))
                    scratch = None            # the verify job owns it now
                    if _shadow_thread[0] is None or not _shadow_thread[0].is_alive():
                        _shadow_thread[0] = threading.Thread(target=_shadow_worker,
                                                             name="narwhal-mirror-shadow", daemon=True)
                        _shadow_thread[0].start()
                    _shadow_wake.notify_all()
                _count("blocking_write_seconds", round(time.perf_counter() - began, 6))
                return None
        _record("write", outcome, stage, reason, report, time.perf_counter() - began, scratch)
        return f"{outcome.replace('_', ' ')} at {stage}: {reason or 'no reason given'}"
    except MirrorUnavailable as exc:
        _record("write", "unavailable", "setup", str(exc))
        return f"unavailable: {exc}"
    except Exception as exc:  # noqa: BLE001 -- the native writer never fails the save
        _record("write", "failed", "handover", f"{type(exc).__name__}: {exc}")
        return f"failed: {type(exc).__name__}: {exc}"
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
    """At exit: let a running job finish briefly, then drop the waiting job's scratch."""
    shadow_wait(5.0)
    with _SHADOW_LOCK:
        left, _shadow_queue[:] = list(_shadow_queue), []
    for job in left:
        if job[2] == "verify":
            _record("write", "superseded", "exit", "the app exited before this save's native check ran")
        _remove(job[0])


atexit.register(_shadow_exit)
