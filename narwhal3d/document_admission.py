"""SDK extraction and calls for exact-admission receipts; Rust owns the receipts.

`native/application_core/src/admission.rs` hashes the loaded runtime, issues, stores,
authenticates and merges receipts (BH-0017). A receipt only ever spares a repeat of proofs
for identical master bytes and identical proxy/recipe/summary inputs under the identical
`contract()`; every problem means full validation. Python only reads values out of
rhino3dm and native shape values and marshals the calls; there is no Python fallback.
"""
from contextlib import contextmanager
import ctypes
import hashlib
import importlib
import json
import os
from pathlib import Path
import tempfile

ENVIRONMENT = "NARWHAL_DOCUMENT_ADMISSION_HINTS"
WORKER_IMAGES_ENV = "NARWHAL_DOCUMENT_RUNTIME_IMAGES"
OUTPUT = "admission.json"
_DIGEST_KEY = "Narwhal3D:NativeMasterSHA256"


def call(op, **fields):
    """One native request. A missing or changed runtime file raises OSError/RuntimeError."""
    from . import native_document_session as session
    library = session.load_library()
    try:
        function = library.narwhal_admission_json
        if library.narwhal_admission_abi() != 1:
            raise session.SessionUnavailable("native admission ABI must be 1")
    except AttributeError as exc:
        raise session.SessionUnavailable(
            "native admission exports unavailable; rebuild application-core") from exc
    function.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t]
    function.restype = ctypes.c_ssize_t
    request = json.dumps({"op": op, **fields}, allow_nan=False, default=str).encode()
    output = ctypes.create_string_buffer(65536)
    size = function(request, len(request), output, len(output))
    if size > len(output):  # the finished reply is kept; an empty request only copies it
        output = ctypes.create_string_buffer(size)
        size = function(None, 0, output, size)
    reply = json.loads(output.raw[:size])
    if reply["status"] != "ok":
        raise (OSError if reply["code"] == "io" else RuntimeError)(
            reply.get("detail", "native admission: " + reply["code"]))
    return reply["value"]


def worker_runtime_images():
    """Host-loader witnesses for Blender's TBB images, not document-supplied paths.

    A standalone bundled Python lacks Blender's preloaded threading/allocator
    images. Loading the same images preserves the full existing runtime identity;
    removing them from the identity would silently weaken admission.
    """
    return call("worker_images")


def _runtime():
    import rhino3dm
    from . import native_document_session, native_geometry
    from .kernel import occt_backend
    kernel_version, binding = occt_backend.document_kernel_binding()
    # Precisely the ABI/capability-aware resolver recipe replay uses, including its cached
    # binding. Candidates also cover a default installed after the parent cached its absence.
    with native_geometry._lock:
        selected = native_geometry._load_locked()
        candidates = native_geometry._candidates()
    return {"sdk_version": str(rhino3dm.__version__), "kernel_version": kernel_version,
            "decoder": importlib.import_module("rhino3dm._rhino3dm").__file__,
            "kernel_binding": binding, "core": native_document_session.load_library()._name,
            "sources": [__file__, native_geometry.__file__],
            "geometry": selected and selected.path, "candidates": candidates}


def runtime_identity():
    """Digest list of the actual decoder/kernel/replay binaries, as comparable JSON text."""
    return call("runtime_identity", runtime=_runtime())


def contract():
    """Invalidate receipts on decoder, serializer, kernel or native-helper changes."""
    from . import native_document
    root = Path(__file__).resolve().parent
    return call("contract", runtime=_runtime(),
                executable=native_document.executable("display-proxy-equivalence-v1"),
                sources=[root / name for name in (
                    "document_admission.py", "document_worker.py", "document_compat.py",
                    "document_proxy.py", "narwhal_document.py", "bridge.py", "kernel/__init__.py",
                    "kernel/occt_backend.py", "native_document.py")])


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
    """{token: [bounds fact rows, recipe-identity flag]} the trusted parent handed over."""
    path = os.environ.get(ENVIRONMENT)
    return call("read_hints", path=path) if path else {}


def _store_dir():
    return (os.environ.get("NARWHAL3D_DATA_DIR")
            or Path.home() / ".local" / "share" / "narwhal3d")


@contextmanager
def hints(reuse):
    if reuse and call("load", folder=_store_dir(), contract=None):
        call("load", folder=_store_dir(), contract=contract())
    with tempfile.TemporaryDirectory(prefix="narwhal-admission-") as folder:
        path = os.path.join(folder, "receipts.json")
        yield {ENVIRONMENT: path if reuse and call("write_hints", path=path) else ""}


def publish(output, receipts, proofs=None):
    proofs = {token: proof for token, proof in (proofs or {}).items() if token}
    call("publish", path=output / OUTPUT, tokens=receipts,
         facts={token: rows for token, (rows, _identity) in proofs.items()},
         identity=[token for token, (_rows, identity) in proofs.items() if identity])


def remember(output):
    """Called only after the supervised worker has accepted the COMPLETE candidate."""
    call("remember", path=output / OUTPUT, folder=_store_dir(), contract=contract())
