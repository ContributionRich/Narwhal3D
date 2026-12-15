"""Reuse of exact worker admission for unchanged serialized shape pairs.

These are worker-issued receipts, never file-supplied claims. The worker still parses
the staged metadata, checks master coverage and every payload digest; only identical
master bytes and exact proxy/recipe/summary validation inputs under the identical
decoder `contract()` can reuse earlier work.

BH-0017: receipts also persist in the app's data folder so the owner's daily Open of an
unchanged project does not repeat ~1 minute of proofs in every new process. The store is
bound to `contract()` (any runtime/source change empties it) and authenticated with a
per-installation random key that never leaves that folder, so neither a project file nor
a copied/edited store can add a receipt; a changed master or proxy has a different token
and is fully validated. Python only because the receipts, contract and worker hand-off
it extends live here; no geometry is computed.
Python bridges the openNURBS serializer and supervised worker; geometry stays in OCCT.
"""
from collections import OrderedDict
from contextlib import contextmanager
import hashlib
import hmac
import importlib
import json
import os
from pathlib import Path
import tempfile
import sys

MAX_RECEIPTS = 256
MAX_HINT_BYTES = 1024 * 1024
#: Exact bounds measured while issuing a receipt (at most this many rows per token).
MAX_FACT_ROWS = 8
ENVIRONMENT = "NARWHAL_DOCUMENT_ADMISSION_HINTS"
OUTPUT = "admission.json"
_DIGEST_KEY = "Narwhal3D:NativeMasterSHA256"
_receipts = OrderedDict()
STORE = "admission-receipts.json"
STORE_KEY = "admission-receipts.key"
_persisted_loaded = False


def _fact_rows(value):
    """Shape-checked `[[wrapper, enum, size, sha256], [[x, y, z], [x, y, z]]], ...]` or ()."""
    try:
        if not isinstance(value, list) or len(value) > MAX_FACT_ROWS:
            return ()
        rows = []
        for key, bounds in value:
            if (not isinstance(key, list) or len(key) != 4 or not isinstance(key[0], str)
                    or type(key[1]) is not int or type(key[2]) is not int
                    or not isinstance(key[3], str) or len(key[3]) != 64
                    or not isinstance(bounds, list) or len(bounds) != 2
                    or any(not isinstance(point, list) or len(point) != 3
                           or any(type(v) not in (int, float) for v in point) for point in bounds)):
                return ()
            rows.append([list(key), [list(point) for point in bounds]])
        return tuple(rows)
    except (TypeError, ValueError):
        return ()


def _proof(value):
    """(bounds fact rows, recipe-identity flag) a receipt carries; empty for bare tokens."""
    return value if isinstance(value, tuple) and len(value) == 2 else ((), False)


def _parse_receipts(value):
    """{token: (fact rows, identity)} from a token list or {"tokens", "facts", "identity"}.

    The identity flag only lets Open TRY the recipe replay, which it still compares
    byte for byte; it never admits geometry."""
    facts, identity = {}, ()
    if isinstance(value, dict):
        facts = value.get("facts") if isinstance(value.get("facts"), dict) else {}
        identity = value.get("identity") if isinstance(value.get("identity"), list) else ()
        value = value.get("tokens")
    return {token: (_fact_rows(facts.get(token)), token in identity) for token in _tokens(value)}


def _tokens(value):
    if not isinstance(value, list) or len(value) > MAX_RECEIPTS:
        return ()
    return tuple(token for token in value if isinstance(token, str) and len(token) == 64
                 and all(c in "0123456789abcdef" for c in token))


# Stat fields are cache guards, not part of the cross-process identity. In particular,
# ctime and inode catch normal replacement even when size and mtime are preserved.
_binary_hashes = OrderedDict()
_loaded_hashes = {}
MAX_BINARY_HASHES = 512


def _stamp(value):
    # Windows st_ctime is not a change time, and MEASURED (CPython 3.13, Windows 11)
    # os.stat() and os.fstat() of the same unchanged DLL disagree on it by ~67 ms, so
    # every packaged Save refused with "runtime binary changed". The real ChangeTime is
    # compared separately there (`_change_time`), so Windows leaves st_ctime out.
    ctime = None if sys.platform == "win32" else value.st_ctime_ns
    return (value.st_dev, value.st_ino, value.st_size, value.st_mtime_ns, ctime)


def _change_time(path):
    # Windows st_ctime is creation time, not POSIX metadata-change time. Query the
    # actual ChangeTime so an in-place same-size/mtime rewrite cannot hit the cache.
    if sys.platform != "win32":
        return None
    import ctypes
    from ctypes import wintypes
    class BasicInfo(ctypes.Structure):
        _fields_ = [(name, ctypes.c_int64) for name in
                    ("creation", "access", "write", "change")] + [("attributes", wintypes.DWORD)]
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    create = kernel.CreateFileW
    create.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD,
                       ctypes.c_void_p, wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
    create.restype = wintypes.HANDLE
    info = kernel.GetFileInformationByHandleEx
    info.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]
    info.restype = wintypes.BOOL
    close = kernel.CloseHandle
    close.argtypes = [wintypes.HANDLE]
    close.restype = wintypes.BOOL
    handle = create(str(path), 0x80, 7, None, 3, 0, None)
    if handle == ctypes.c_void_p(-1).value:
        raise OSError(ctypes.get_last_error(), "cannot inspect runtime binary " + str(path))
    try:
        value = BasicInfo()
        if not info(handle, 0, ctypes.byref(value), ctypes.sizeof(value)):
            raise OSError(ctypes.get_last_error(), "cannot inspect runtime change time")
        return value.change
    finally:
        close(handle)


def _binary_identity(path):
    path = Path(path).resolve(strict=True)
    before = path.stat()
    change_time = _change_time(path)
    cache_key = (str(path), _stamp(before), change_time)
    cached = _binary_hashes.get(cache_key)
    if cached is not None:
        _binary_hashes.move_to_end(cache_key)
        return (str(path), cached)
    from .native_document_session import runtime_file_sha256
    with path.open("rb") as stream:
        if _stamp(os.fstat(stream.fileno())) != _stamp(before):
            raise RuntimeError("runtime binary changed before hashing: " + str(path))
        result = runtime_file_sha256(stream, before.st_size)
        if (_stamp(os.fstat(stream.fileno())) != _stamp(before)
                or _stamp(path.stat()) != _stamp(before)
                or _change_time(path) != change_time):
            raise RuntimeError("runtime binary changed while hashing: " + str(path))
    _binary_hashes[cache_key] = result
    while len(_binary_hashes) > MAX_BINARY_HASHES:
        _binary_hashes.popitem(last=False)
    return (str(path), result)


def _loaded_identity(path):
    # Retain the first observed loaded image as well as current disk bytes. A parent
    # retaining an old mapping must not impersonate a fresh worker after replacement.
    current = _binary_identity(path)
    original = _loaded_hashes.setdefault(current[0], current[1])
    return (current[0], original, current[1])


def _loaded_library_paths():
    """OS loader inventory, not a search through PATH/PYTHONPATH or vendor folders."""
    import ctypes
    if sys.platform.startswith("linux"):
        paths = set()
        with open("/proc/self/maps", encoding="utf-8") as stream:
            for line in stream:
                fields = line.rstrip("\n").split(None, 5)
                if len(fields) == 6 and fields[5].startswith("/"):
                    path = fields[5]
                    if path.endswith(" (deleted)"):
                        # Only runtime images below are refused; unrelated deleted
                        # mappings (e.g. Blender scratch files) do not affect identity.
                        path = path[:-10]
                        if _runtime_image(path):
                            raise RuntimeError("loaded runtime library was removed: " + path)
                    if _runtime_image(path):
                        current = os.stat(path)
                        # MEASURED: maps and stat device numbers differ on this
                        # mounted filesystem for the same unchanged image. Compare
                        # inode here; the hash cache still guards stat device too.
                        if current.st_ino != int(fields[4]):
                            raise RuntimeError("loaded runtime library was replaced: " + path)
                    paths.add(path)
        return paths
    if sys.platform == "win32":
        from ctypes import wintypes
        process = ctypes.WinDLL("kernel32", use_last_error=True)
        process.GetCurrentProcess.restype = wintypes.HANDLE
        psapi = ctypes.WinDLL("psapi", use_last_error=True)
        enum = psapi.EnumProcessModules
        enum.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.HMODULE),
                         wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
        enum.restype = wintypes.BOOL
        filename = psapi.GetModuleFileNameExW
        filename.argtypes = [wintypes.HANDLE, wintypes.HMODULE,
                             wintypes.LPWSTR, wintypes.DWORD]
        filename.restype = wintypes.DWORD
        handle = process.GetCurrentProcess()
        capacity = 256
        while True:
            modules = (wintypes.HMODULE * capacity)()
            needed = wintypes.DWORD()
            if not enum(handle, modules, ctypes.sizeof(modules), ctypes.byref(needed)):
                raise OSError(ctypes.get_last_error(), "cannot enumerate runtime libraries")
            if needed.value <= ctypes.sizeof(modules):
                break
            capacity = needed.value // ctypes.sizeof(wintypes.HMODULE) + 1
        paths = set()
        for module in modules[:needed.value // ctypes.sizeof(wintypes.HMODULE)]:
            buffer = ctypes.create_unicode_buffer(32768)
            size = filename(handle, module, buffer, len(buffer))
            if not size or size >= len(buffer):
                raise OSError(ctypes.get_last_error(), "cannot identify runtime library")
            paths.add(buffer.value)
        return paths
    raise RuntimeError("runtime library identity unsupported on " + sys.platform)


def _kernel_library(path):
    name = Path(path).name.lower()
    return name.startswith(("libtk", "tk", "libtbb", "tbb"))


def _runtime_image(path):
    name = Path(path).name.lower()
    return (_kernel_library(path) or name.startswith(
        ("_rhino3dm.", "ocp.", "libnarwhal_geometry_core.", "narwhal_geometry_core.")))


WORKER_IMAGES_ENV = "NARWHAL_DOCUMENT_RUNTIME_IMAGES"


def worker_runtime_images():
    """Host-loader witnesses for Blender's TBB images, not document-supplied paths.

    A standalone bundled Python lacks Blender's preloaded threading/allocator
    images. Loading the same images preserves the full existing runtime identity;
    removing them from the identity would silently weaken admission.
    """
    images = []
    seen = set()
    for path in sorted(_loaded_library_paths()):
        if Path(path).name.lower().startswith(('libtbb', 'tbb')):
            absolute = str(Path(path).resolve(strict=True))
            if absolute in seen:
                continue
            seen.add(absolute)
            _path, loaded, current = _loaded_identity(absolute)
            if loaded != current:
                raise RuntimeError('loaded threading runtime changed on disk')
            images.append([absolute,current])
    if len(images)>16:
        raise RuntimeError('threading runtime image inventory exceeds limit')
    return json.dumps(images,separators=(',',':'))


def runtime_identity():
    """Hash actual decoder/kernel/replay binaries for admission and Save summaries.

    The result is a deterministic, hashable tuple for equivalent parent/worker runtimes.
    Python is only OS-loader/serializer orchestration here; no geometry computation.
    Missing required binaries or an unreadable loader inventory fail closed. This is
    replacement detection, not attestation against a malicious host or memory patching.
    """
    import rhino3dm
    from . import native_geometry
    from .kernel import occt_backend
    decoder = importlib.import_module("rhino3dm._rhino3dm")
    kernel_version, binding_path = occt_backend.document_kernel_binding()
    # Use precisely the ABI/capability-aware resolver used by recipe replay, including
    # its cached loaded binding. Candidate witnesses also cover newly installed defaults
    # when the parent has cached unavailability and a new worker can now load them.
    with native_geometry._lock:
        selected = native_geometry._load_locked()
        geometry = _loaded_identity(selected.path) if selected is not None else None
        candidates = []
        for path in native_geometry._candidates():
            if path.is_file():
                candidates.append(_binary_identity(path))
            else:
                candidates.append((str(path.resolve()), None))
    libraries = tuple(sorted({_loaded_identity(path) for path in _loaded_library_paths()
                              if _kernel_library(path)}))
    return ("document-runtime-v2", str(rhino3dm.__version__),
            _loaded_identity(decoder.__file__), kernel_version,
            _loaded_identity(binding_path), libraries,
            _binary_identity(__file__), _binary_identity(native_geometry.__file__),
            geometry, tuple(candidates))


def contract():
    """Invalidate receipts on decoder, serializer, kernel or native-helper changes."""
    from . import native_document
    root = Path(__file__).resolve().parent
    digest = hashlib.sha256(b"narwhal-exact-admission-v2\0")
    for name in ("document_admission.py", "document_worker.py", "document_compat.py",
                 "document_proxy.py", "narwhal_document.py", "bridge.py",
                 "kernel/__init__.py", "kernel/occt_backend.py", "native_document.py"):
        digest.update((root / name).read_bytes())
    digest.update(repr(runtime_identity()).encode())
    executable = native_document.executable("display-proxy-equivalence-v1")
    digest.update(repr(_binary_identity(executable) if executable is not None else None).encode())
    return digest.hexdigest()


def key(proxy, record, tolerance, binary_format, decoder, *, native_digest=None):
    """Bind every input the exact reader checks, without editing the candidate.

    openNURBS user-data serialization carries a modification counter, so Encode() is
    not a stable geometry witness. Use the same exact NURBS faces/edges/loops that the
    validator reads, plus raw bounds, validity, closure and all user strings. Only the
    process-local kernel handle is omitted. No surface or curve is sampled.
    """
    from . import bridge, kernel
    if not hasattr(proxy, "Faces"):
        return None
    strings = [tuple(pair) for pair in proxy.GetUserStrings()]
    handles = [pair for pair in strings if pair[0].casefold() == kernel.MASTER_KEY.casefold()]
    if len(handles) != 1 or handles[0][0] != kernel.MASTER_KEY:
        return None  # Ambiguous metadata is never normalized for reuse.
    strings = [pair for pair in strings if pair[0] != kernel.MASTER_KEY]
    if native_digest is not None:
        digests = [pair for pair in strings if pair[0].casefold() == _DIGEST_KEY.casefold()]
        if len(digests) != 1 or digests[0][0] != _DIGEST_KEY:
            return None
        strings = [(name, native_digest if name == _DIGEST_KEY else value)
                   for name, value in strings]
    box = proxy.GetBoundingBox()
    encoded = (type(proxy).__name__, bridge.brep_data(proxy), strings,
               bool(proxy.IsValid), bool(proxy.IsSolid),
               (box.Min.X, box.Min.Y, box.Min.Z, box.Max.X, box.Max.Y, box.Max.Z))
    value = (decoder, binary_format, tolerance, record, encoded)
    try:
        packed = json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False)
    except (ValueError, TypeError):
        return None  # Invalid summaries still go through the full reader's refusal path.
    return hashlib.sha256(packed.encode()).hexdigest()


def canonical_key(proxy, record, canonical, tolerance, binary_format, decoder):
    """Also recognize the exact bytes that a successful Open publishes for next Save."""
    digest = hashlib.sha256(canonical).hexdigest()
    return key(proxy, dict(record, sha256=digest), tolerance, binary_format, decoder,
               native_digest=digest)


def read_hints():
    path = os.environ.get(ENVIRONMENT)
    if not path:
        return {}
    candidate = Path(path)
    try:
        if candidate.is_symlink() or candidate.stat().st_size > MAX_HINT_BYTES:
            return {}
        return _parse_receipts(json.loads(candidate.read_text()))
    except (OSError, ValueError, TypeError):
        return {}  # No usable receipt means full validation, never admission.


def _store_dir():
    return Path(os.environ.get("NARWHAL3D_DATA_DIR")
                or Path.home() / ".local" / "share" / "narwhal3d")


def _read_private(path, limit):
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_BINARY", 0)
    handle = os.open(path, flags)
    with os.fdopen(handle, "rb") as stream:
        return stream.read(limit + 1)


def _store_key(create):
    path = _store_dir() / STORE_KEY
    try:
        key = _read_private(path, 32)
        return key if len(key) == 32 else None
    except FileNotFoundError:
        if not create:
            return None
    except OSError:
        return None
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
        handle = os.open(path, flags, 0o600)
        key = os.urandom(32)
        with os.fdopen(handle, "wb") as stream:
            stream.write(key)
        return key
    except FileExistsError:
        return _store_key(False)
    except OSError:
        return None


def _store_mac(key, binding, receipts):
    body = json.dumps(["narwhal-admission-store-v1", binding, receipts],
                      sort_keys=True, separators=(",", ":")).encode()
    return hmac.new(key, body, hashlib.sha256).hexdigest()


def load_persisted():
    """Merge authenticated receipts of THIS contract once per process; else nothing."""
    global _persisted_loaded
    if _persisted_loaded:
        return
    _persisted_loaded = True
    key = _store_key(False)
    if key is None:
        return
    try:
        stored = json.loads(_read_private(_store_dir() / STORE, MAX_HINT_BYTES * 2))
        binding = contract()
        if (stored.get("contract") != binding
                or not hmac.compare_digest(str(stored.get("mac")),
                                           _store_mac(key, binding, stored.get("receipts")))):
            return  # Stale runtime, edited or foreign store: full validation.
        tokens = _parse_receipts(stored.get("receipts"))
    except (OSError, ValueError, TypeError, AttributeError):
        return
    for token in reversed(list(tokens)):
        if token not in _receipts:
            _receipts[token] = tokens[token]
            _receipts.move_to_end(token, last=False)
    while len(_receipts) > MAX_RECEIPTS:
        _receipts.popitem(last=False)


def _persist():
    key = _store_key(True)
    if key is None:
        return
    try:
        binding = contract()
        receipts = json.loads(json.dumps(_encode(_receipts)))
        data = json.dumps({"contract": binding, "receipts": receipts,
                           "mac": _store_mac(key, binding, receipts)}).encode()
        target = _store_dir() / STORE
        with tempfile.NamedTemporaryFile(dir=target.parent, prefix=".admission-",
                                         delete=False) as stream:
            stream.write(data)
        os.chmod(stream.name, 0o600)
        os.replace(stream.name, target)
    except (OSError, ValueError):
        pass  # An unwritable data folder only costs speed: full validation next time.


@contextmanager
def hints(reuse):
    if reuse:
        load_persisted()
    if not reuse or not _receipts:
        yield {ENVIRONMENT: ""}
        return
    with tempfile.TemporaryDirectory(prefix="narwhal-admission-") as folder:
        path = Path(folder) / "receipts.json"
        path.write_text(json.dumps(_encode(_receipts)))
        path.chmod(0o600)
        yield {ENVIRONMENT: str(path)}


def _encode(receipts):
    tokens = list(receipts)
    proofs = {token: _proof(receipts[token]) for token in tokens}
    return {"tokens": tokens,
            "facts": {token: list(proofs[token][0]) for token in tokens if proofs[token][0]},
            "identity": [token for token in tokens if proofs[token][1]]}


def publish(output, receipts, proofs=None):
    tokens = list(dict.fromkeys(token for token in receipts if token))[:MAX_RECEIPTS]
    proofs = proofs or {}
    (output / OUTPUT).write_text(json.dumps(_encode(
        {token: (_fact_rows(_proof(proofs.get(token))[0]), bool(_proof(proofs.get(token))[1]))
         for token in tokens})))


def remember(output):
    """Called only after the supervised worker has accepted the COMPLETE candidate."""
    path = output / OUTPUT
    try:
        if path.is_symlink() or path.stat().st_size > MAX_HINT_BYTES:
            return
        tokens = _parse_receipts(json.loads(path.read_text()))
    except (OSError, ValueError, TypeError):
        return
    load_persisted()
    for token, rows in tokens.items():
        old = _proof(_receipts.get(token))
        _receipts[token] = (rows[0] or old[0], rows[1] or old[1])
        _receipts.move_to_end(token)
        while len(_receipts) > MAX_RECEIPTS:
            _receipts.popitem(last=False)
    if tokens:
        _persist()
