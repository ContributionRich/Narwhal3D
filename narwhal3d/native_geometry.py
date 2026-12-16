"""Minimal ctypes boundary for ABI-4 exact-geometry edit sessions.

Geometry creation, traversal, selection, and policy stay in the native core.  Callers
lazily supply opaque BinTools bytes only when a session must be imported.
"""
from __future__ import annotations

from collections import OrderedDict
import ctypes
import os
from pathlib import Path
import sys
import threading

ABI_VERSION = 4
MAX_BUFFER_BYTES = 512 * 1024 * 1024
VALIDATION_LIVE = 1
VALIDATION_COMMIT = 2
STATUS_OK = 0
STATUS_LIMIT_EXCEEDED = -2
STATUS_POLICY_REFUSED = -7
STATUS_SMOOTHNESS_CREASE = -8
CAP_EDIT_SESSIONS = 1 << 5
CAP_SWEEP1_PARALLEL = 1 << 6
_REFUSAL_DETAILS = {
    1: "input is neither one airtight solid nor one valid face",
    2: "component index is outside the BRep",
    3: "selected or incident topology is degenerate",
    4: "affected boundary topology is not supported exactly",
    5: "strict selected-component containment was not preserved",
    6: "the requested move changed topology",
    7: "no valid exact local-move candidate exists",
    8: "more than one exact local-move candidate remains",
    9: "the exact local move would introduce a smoothness crease",
    10: "the exact local move exceeded its tolerance budget",
    11: "the requested move would self-intersect",
    12: "the requested move exceeded native resource limits",
}

_ENV = "NARWHAL_GEOMETRY_CORE"
_MAX_SESSIONS = 8
_ByteP = ctypes.POINTER(ctypes.c_ubyte)
_Certificate = ctypes.c_uint64 * 31  # 248 bytes, naturally aligned to 8 bytes.
_CertificateP = ctypes.POINTER(_Certificate)
_lock = threading.RLock()
_sessions = OrderedDict()
_signature = None
_binding_cache = None
_backend_detail = "not checked"
_cdll_factory = ctypes.CDLL
_windows_dll_directory_handles = {}


class MoveResult:
    """One explicit native outcome: ``ok``, ``unavailable``, ``refused``, or ``error``."""

    __slots__ = ("kind", "data", "status", "refusal_reason", "detail")

    def __init__(self, kind, data=None, status=None, refusal_reason=0, detail=""):
        self.kind = kind
        self.data = data
        self.status = status
        self.refusal_reason = refusal_reason
        self.detail = detail

    @property
    def ok(self):
        return self.kind == "ok"

    @property
    def unavailable(self):
        return self.kind == "unavailable"

    @property
    def refused(self):
        return self.kind == "refused"


class _Binding:
    __slots__ = ("library", "path", "import_session", "move_mode", "release")

    def __init__(self, library, path, import_session, move_mode, release):
        self.library = library
        self.path = path
        self.import_session = import_session
        self.move_mode = move_mode
        self.release = release


class _Session:
    __slots__ = ("source_identity", "handle", "binding")

    def __init__(self, source_identity, handle, binding):
        self.source_identity = source_identity
        self.handle = handle
        self.binding = binding


def _library_name():
    if sys.platform == "win32":
        return "narwhal_geometry_core.dll"
    return "libnarwhal_geometry_core.so"


def _platform_key():
    if sys.platform == "win32":
        return "windows-x86_64"
    return "linux-x86_64"


def _candidates():
    explicit = os.environ.get(_ENV)
    if explicit:
        return (Path(explicit).expanduser(),)
    root = Path(__file__).resolve().parents[1]
    name = _library_name()
    platform_key = _platform_key()
    return (
        Path(__file__).resolve().parent / "native" / name,
        root / "runtime" / platform_key / "bin" / name,
        root / "artifacts" / "geometry-core" / platform_key / name,
    )


def _windows_occt_dll_directories(search_paths=None, platform=None):
    """Return bounded active-wheel DLL directories for Windows dependency loading."""
    if (sys.platform if platform is None else platform) != "win32":
        return ()
    paths = sys.path if search_paths is None else search_paths
    found = []
    seen = set()
    for value in paths:
        if not value:
            continue
        base = Path(value)
        candidate = (base if base.name.lower() == "cadquery_ocp_novtk.libs"
                     else base / "cadquery_ocp_novtk.libs")
        try:
            if not candidate.is_dir():
                continue
            key = os.path.normcase(str(candidate.resolve()))
        except (OSError, RuntimeError):
            continue
        if key not in seen:
            seen.add(key)
            found.append(candidate)
    return tuple(found)


def _register_windows_dependencies():
    if sys.platform != "win32" or not hasattr(os, "add_dll_directory"):
        return
    for directory in _windows_occt_dll_directories():
        key = os.path.normcase(str(directory.resolve()))
        if key in _windows_dll_directory_handles:
            continue
        _windows_dll_directory_handles[key] = os.add_dll_directory(str(directory))


def _release_all_locked():
    while _sessions:
        _key, session = _sessions.popitem(last=False)
        try:
            session.binding.release(session.handle)
        except Exception:
            pass


def _load_locked():
    global _signature, _binding_cache, _backend_detail
    explicit = os.environ.get(_ENV)
    signature = explicit or "<packaged>"
    if signature == _signature:
        return _binding_cache
    _release_all_locked()
    _signature = signature
    _binding_cache = None
    _backend_detail = "native geometry core unavailable"
    for path in _candidates():
        try:
            if not path.is_file():
                continue
            _register_windows_dependencies()
            library = _cdll_factory(str(path))
            version = library.narwhal_geometry_core_abi_version
            version.argtypes = []
            version.restype = ctypes.c_uint32
            capabilities = library.narwhal_geometry_core_capabilities
            capabilities.argtypes = []
            capabilities.restype = ctypes.c_uint64
            actual_abi = int(version())
            if actual_abi != ABI_VERSION:
                _backend_detail = f"native geometry ABI {actual_abi}, expected {ABI_VERSION}: {path}"
                continue
            if not (int(capabilities()) & CAP_EDIT_SESSIONS):
                _backend_detail = f"native geometry core lacks edit sessions: {path}"
                continue
            import_session = library.narwhal_geometry_core_edit_session_import
            import_session.argtypes = [_ByteP, ctypes.c_size_t, ctypes.POINTER(ctypes.c_uint64)]
            import_session.restype = ctypes.c_int32
            move_mode = library.narwhal_geometry_core_edit_session_move_mode
            move_mode.argtypes = [
                ctypes.c_uint64, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint64,
                ctypes.c_double, ctypes.c_double, ctypes.c_double,
                _ByteP, ctypes.c_size_t, _CertificateP,
            ]
            move_mode.restype = ctypes.c_int64
            release = library.narwhal_geometry_core_edit_session_release
            release.argtypes = [ctypes.c_uint64]
            release.restype = ctypes.c_int32
        except (AttributeError, OSError, TypeError, ValueError) as exc:
            _backend_detail = f"could not load native geometry core {path}: {exc}"
            continue
        _binding_cache = _Binding(library, path, import_session, move_mode, release)
        _backend_detail = f"native geometry ABI {ABI_VERSION}: {path}"
        return _binding_cache
    return None


def backend_status():
    with _lock:
        _load_locked()
        return _backend_detail


def available():
    with _lock:
        return _load_locked() is not None


def _outcome(status, certificate=None, detail=""):
    refusal_reason = 0
    certificate_status = status
    failure_stage = 0
    failure_detail = 0
    diagnostics = ""
    if certificate is not None:
        certificate_status = ctypes.c_int32.from_buffer(certificate, 8).value
        refusal_reason = ctypes.c_uint32.from_buffer(certificate, 12).value
        failure_stage = ctypes.c_uint32.from_buffer(certificate, 72).value
        failure_detail = ctypes.c_uint32.from_buffer(certificate, 76).value
        reconstructed = ctypes.c_uint32.from_buffer(certificate, 60).value
        reconstructed_bspline = ctypes.c_uint32.from_buffer(certificate, 64).value
        internal_knots = ctypes.c_uint32.from_buffer(certificate, 68).value
        max_boundary = ctypes.c_double.from_buffer(certificate, 120).value
        max_jump = ctypes.c_double.from_buffer(certificate, 128).value
        if any((failure_stage, reconstructed, reconstructed_bspline, internal_knots,
                max_boundary, max_jump)):
            verify_detail = str(failure_detail)
            if failure_stage == 2:
                edge_index = failure_detail & 0x0FFFFFFF
                flags = (
                    f"edge {edge_index}, changed={bool(failure_detail & 0x80000000)}, "
                    f"endpoints={bool(failure_detail & 0x40000000)}, "
                    f"semantic={bool(failure_detail & 0x20000000)}, "
                    f"geometry={bool(failure_detail & 0x10000000)}")
                verify_detail = flags
            diagnostics = (
                f"; verify={failure_stage}:{verify_detail}, rebuilt={reconstructed}/"
                f"{reconstructed_bspline}, knots={internal_knots}, "
                f"boundary={max_boundary:.3g}, normal_jump={max_jump:.3g}")
        if status >= 0 and certificate_status < 0:
            status = certificate_status
    kind = ("refused" if refusal_reason or status in
            (STATUS_POLICY_REFUSED, STATUS_SMOOTHNESS_CREASE) else "error")
    if kind == "refused":
        reason = _REFUSAL_DETAILS.get(refusal_reason, "native exact local move was refused")
        detail = f"native local move refused: {reason}{diagnostics}"
    return MoveResult(kind, status=status, refusal_reason=refusal_reason, detail=detail)


def _source_bytes(supplier):
    try:
        raw = supplier()
    except Exception as exc:
        return None, MoveResult("error", detail=f"BRep supplier failed: {exc}")
    if not isinstance(raw, (bytes, bytearray, memoryview)):
        return None, MoveResult("error", detail="BRep supplier must return bytes-like data")
    try:
        data = bytes(raw)
    except (TypeError, ValueError) as exc:
        return None, MoveResult("error", detail=f"invalid BRep bytes: {exc}")
    if not data:
        return None, MoveResult("error", status=-1, detail="BRep bytes are empty")
    if len(data) > MAX_BUFFER_BYTES:
        return None, MoveResult("error", status=STATUS_LIMIT_EXCEEDED,
                                detail="BRep bytes exceed 512 MiB")
    return data, None


def move_component(source_identity, encoded_brep_supplier, kind, index, vector, live=False):
    """Move one native component without implementing or falling back to geometry in Python."""
    with _lock:
        binding = _load_locked()
        if binding is None:
            return MoveResult("unavailable", detail=_backend_detail)
        try:
            component_kind = int(kind)
            component_index = int(index)
            dx, dy, dz = float(vector[0]), float(vector[1]), float(vector[2])
        except (IndexError, TypeError, ValueError, OverflowError) as exc:
            return MoveResult("error", status=-1, detail=f"invalid move arguments: {exc}")

        key = id(source_identity)
        session = _sessions.get(key)
        if session is not None and session.source_identity is not source_identity:
            _sessions.pop(key)
            try:
                session.binding.release(session.handle)
            except Exception:
                pass
            session = None
        if session is None:
            data, error = _source_bytes(encoded_brep_supplier)
            if error is not None:
                return error
            if data is None:  # Defensive narrowing; _source_bytes always returns one side.
                return MoveResult("error", status=-6, detail="BRep supplier returned no result")
            source = (ctypes.c_ubyte * len(data)).from_buffer_copy(data)
            handle = ctypes.c_uint64()
            try:
                status = int(binding.import_session(source, len(data), ctypes.byref(handle)))
            except Exception as exc:
                return MoveResult("error", detail=f"native session import failed: {exc}")
            if status != STATUS_OK or not handle.value:
                return _outcome(status, detail="native session import refused or failed")
            session = _Session(source_identity, int(handle.value), binding)
            _sessions[key] = session
            while len(_sessions) > _MAX_SESSIONS:
                _old_key, old = _sessions.popitem(last=False)
                try:
                    old.binding.release(old.handle)
                except Exception:
                    pass
        else:
            _sessions.move_to_end(key)

        mode = VALIDATION_LIVE if live else VALIDATION_COMMIT
        certificate = _Certificate()
        arguments = (session.handle, mode, component_kind, component_index,
                     dx, dy, dz)
        try:
            required = int(binding.move_mode(
                *arguments, None, 0, ctypes.byref(certificate)))
        except Exception as exc:
            return MoveResult("error", detail=f"native move failed: {exc}")
        if required < 0:
            return _outcome(required, certificate, "native move refused or failed")
        if required <= 0 or required > MAX_BUFFER_BYTES:
            status = STATUS_LIMIT_EXCEEDED if required > MAX_BUFFER_BYTES else -6
            return MoveResult("error", status=status,
                              detail=f"invalid native output size: {required}")
        output = (ctypes.c_ubyte * required)()
        certificate = _Certificate()
        try:
            written = int(binding.move_mode(
                *arguments, output, required, ctypes.byref(certificate)))
        except Exception as exc:
            return MoveResult("error", detail=f"native output copy failed: {exc}")
        if written < 0:
            return _outcome(written, certificate, "native output copy refused or failed")
        if written != required:
            return MoveResult("error", status=-6,
                              detail=f"native output size changed from {required} to {written}")
        certificate_status = ctypes.c_int32.from_buffer(certificate, 8).value
        if certificate_status != STATUS_OK:
            return _outcome(certificate_status, certificate,
                            "native certificate reported failure")
        return MoveResult("ok", data=bytes(output), status=STATUS_OK)


class SweepReport(ctypes.Structure):
    _fields_ = [("struct_size", ctypes.c_uint32), ("version", ctypes.c_uint32),
                ("status", ctypes.c_int32), ("reason", ctypes.c_uint32),
                ("section_control_error_bound", ctypes.c_double),
                ("min_axial_increment", ctypes.c_double),
                ("min_transverse_increment", ctypes.c_double),
                ("projected_jacobian_lower_bound", ctypes.c_double)]


_SWEEP_REFUSALS = {
    1: "malformed or nonfinite parallel-section input",
    2: "parallel-section axes must be orthonormal",
    3: "section parameters must run from 0 to 1 in order, separated by at least 0.05",
    4: "closed, degenerate or nonmonotone rail is unsupported",
    5: "section anchor/parallel plane or interpolation error exceeds tolerance",
    6: "degenerate, folded or nonmonotone section control net is unsupported",
}


def sweep1_parallel_available():
    with _lock:
        binding = _load_locked()
        return (binding is not None
                and bool(int(binding.library.narwhal_geometry_core_capabilities())
                         & CAP_SWEEP1_PARALLEL)
                and hasattr(binding.library, "narwhal_geometry_core_sweep1_parallel_v1"))


def sweep1_parallel(packed):
    """Transport bounded doubles to Rust; return (explicit outcome, report dict)."""
    with _lock:
        if not sweep1_parallel_available():
            return MoveResult("unavailable", detail="native parallel-section Sweep1 capability unavailable"), {}
        if not 1 <= len(packed) <= 65:
            return MoveResult("error", status=-1, detail="invalid parallel-section input size"), {}
        binding = _load_locked()
        fn = binding.library.narwhal_geometry_core_sweep1_parallel_v1
        fn.argtypes = [ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                       _ByteP, ctypes.c_size_t, ctypes.POINTER(SweepReport)]
        fn.restype = ctypes.c_int64
        try:
            source = (ctypes.c_double * len(packed))(*packed)
            info = SweepReport()
            required = int(fn(source, len(packed), None, 0, ctypes.byref(info)))
            if info.struct_size != ctypes.sizeof(SweepReport) or info.version != 1:
                return MoveResult("error", detail="native sweep report version/layout mismatch"), {}
            if required <= 0 or required > MAX_BUFFER_BYTES:
                return MoveResult("refused" if info.reason else "error", status=required,
                                  refusal_reason=info.reason,
                                  detail=_SWEEP_REFUSALS.get(info.reason, "native sweep construction failed")), {}
            output = (ctypes.c_ubyte * required)()
            written = int(fn(source, len(packed), output, required, ctypes.byref(info)))
            if written != required or info.status != 0:
                return MoveResult("error", status=written, detail="native sweep output failed"), {}
        except (TypeError, ValueError, OverflowError, OSError) as exc:
            return MoveResult("error", detail=f"native sweep transport failed: {exc}"), {}
        report = {name: getattr(info, name) for name, _ in SweepReport._fields_}
        return MoveResult("ok", data=bytes(output), status=0), report


class FreeformReport(ctypes.Structure):
    _fields_ = [("struct_size", ctypes.c_uint32), ("version", ctypes.c_uint32),
                ("status", ctypes.c_int32), ("reason", ctypes.c_uint32),
                ("samples", ctypes.c_uint32), ("patches", ctypes.c_uint32),
                ("proof_cells", ctypes.c_uint32), ("continuity", ctypes.c_uint32),
                ("fit_error", ctypes.c_double), ("section_error", ctypes.c_double),
                ("rail_error", ctypes.c_double), ("law_error", ctypes.c_double),
                ("min_cell_determinant", ctypes.c_double)]


_FREEFORM_REFUSALS = {
    1: "invalid Freeform inputs or tolerance",
    2: "unsupported curve: one smooth rail edge and quadratic single-span sections required",
    3: "section stations must span the rail domain in order, separated by at least 5%",
    4: "closed, discontinuous or degenerate rail/section is unsupported",
    5: "section anchor, normal-plane placement or common rational weights disagree",
    6: "folding/degenerate surface or unable to certify the bounded projection domain",
    7: "Freeform fit, rail or original-section agreement exceeds tolerance",
    8: "Freeform result does not satisfy the C2/complexity contract",
    9: "Freeform result has invalid BRep topology",
}


def sweep1_freeform_available():
    with _lock:
        binding = _load_locked()
        return (binding is not None
                and bool(int(binding.library.narwhal_geometry_core_capabilities()) & (1 << 7))
                and hasattr(binding.library, "narwhal_geometry_core_sweep1_freeform_approx_v1"))


def sweep1_freeform_approx(data, parameters, reverse, tolerance):
    """Opaque exact-curve transport; numerical work belongs to Rust/OCCT."""
    with _lock:
        if not sweep1_freeform_available():
            return MoveResult("unavailable", detail="native multi-section Freeform capability unavailable"), {}
        if not 2 <= len(parameters) <= 4 or len(reverse) != len(parameters):
            return MoveResult("error", detail="two to four explicit section stations required"), {}
        raw, error = _source_bytes(lambda: data)
        if error is not None:
            return error, {}
        if len(raw) > 16 * 1024 * 1024:
            return MoveResult("error", detail="Freeform inputs exceed 16 MiB"), {}
        fn = _load_locked().library.narwhal_geometry_core_sweep1_freeform_approx_v1
        fn.argtypes = [_ByteP, ctypes.c_size_t, ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                       ctypes.c_double, _ByteP, ctypes.c_size_t, ctypes.POINTER(FreeformReport)]
        fn.restype = ctypes.c_int64
        try:
            source = (ctypes.c_ubyte * len(raw)).from_buffer_copy(raw)
            stations = (ctypes.c_double * (2 * len(parameters)))(
                *[v for pair in zip(parameters, reverse) for v in pair])
            info = FreeformReport()
            args = (source, len(raw), stations, len(parameters), float(tolerance))
            needed = int(fn(*args, None, 0, ctypes.byref(info)))
            if info.struct_size != ctypes.sizeof(info) or info.version != 1:
                return MoveResult("error", detail="Freeform report layout mismatch"), {}
            report = {name: getattr(info, name) for name, _ in info._fields_}
            if not 0 < needed <= MAX_BUFFER_BYTES:
                return MoveResult("refused" if info.reason else "error", status=needed,
                                  refusal_reason=info.reason,
                                  detail=_FREEFORM_REFUSALS.get(info.reason, "native Freeform construction failed")), report
            output = (ctypes.c_ubyte * needed)()
            written = int(fn(*args, output, needed, ctypes.byref(info)))
            if written != needed or info.status:
                return MoveResult("error", status=written, detail="Freeform output copy failed"), report
            return MoveResult("ok", data=bytes(output), status=0), report
        except (TypeError, ValueError, OverflowError, OSError) as exc:
            return MoveResult("error", detail=f"Freeform transport failed: {exc}"), {}


class StationReport(ctypes.Structure):
    _fields_ = [("struct_size", ctypes.c_uint32), ("version", ctypes.c_uint32),
                ("status", ctypes.c_int32), ("reason", ctypes.c_uint32),
                ("count", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("first", ctypes.c_double), ("last", ctypes.c_double),
                ("parameters", ctypes.c_double * 4),
                ("points", (ctypes.c_double * 3) * 4), ("max_error", ctypes.c_double)]


_PREPARATION_REFUSALS = {
    1: "invalid physical station input",
    2: "unsupported rail or section curve class",
    3: "physical stations must span rail endpoints in order with at least 5% separation",
    4: "closed, discontinuous or degenerate source curve",
    5: "physical station, section anchor/normal plane or common weights disagree",
    6: "ambiguous physical station: multiple native rail parameters",
    7: "physical station is not on the rail",
    8: "physical station preparation exceeds its resource bound",
}


def prepare_freeform_available():
    with _lock:
        binding = _load_locked()
        return (binding is not None
                and bool(int(binding.library.narwhal_geometry_core_capabilities()) & (1 << 8))
                and hasattr(binding.library, "narwhal_geometry_core_prepare_freeform_v1"))


def prepare_freeform_stations(data, points, reverse, tolerance):
    """Transport exact wires and physical coordinates; no inverse mapping in Python."""
    with _lock:
        if not prepare_freeform_available():
            return MoveResult("unavailable", detail="native Freeform preparation capability unavailable"), {}
        n = len(points)
        if not 2 <= n <= 4 or len(reverse) != n or any(len(p) != 3 for p in points):
            return MoveResult("error", detail="invalid physical station dimensions"), {}
        raw, error = _source_bytes(lambda: data)
        if error is not None:
            return error, {}
        if len(raw) > 16 * 1024 * 1024:
            return MoveResult("error", detail="Freeform inputs exceed 16 MiB"), {}
        fn = _load_locked().library.narwhal_geometry_core_prepare_freeform_v1
        fn.argtypes = [_ByteP, ctypes.c_size_t, ctypes.POINTER(ctypes.c_double), _ByteP,
                       ctypes.c_size_t, ctypes.c_double, ctypes.POINTER(StationReport)]
        fn.restype = ctypes.c_int32
        try:
            source = (ctypes.c_ubyte * len(raw)).from_buffer_copy(raw)
            xyz = (ctypes.c_double * (3*n))(*[v for p in points for v in p])
            flags = (ctypes.c_ubyte * n)(*reverse)
            report = StationReport()
            status = int(fn(source, len(raw), xyz, flags, n, float(tolerance), ctypes.byref(report)))
            if report.struct_size != ctypes.sizeof(report) or report.version != 1:
                return MoveResult("error", detail="native preparation report layout mismatch"), {}
            if status != 0:
                return MoveResult("refused" if report.reason else "error", status=status,
                                  refusal_reason=report.reason,
                                  detail=_PREPARATION_REFUSALS.get(report.reason, "native preparation failed")), {}
            result = dict(parameters=tuple(report.parameters[:n]),
                          points=tuple(tuple(report.points[i]) for i in range(n)),
                          domain=(report.first, report.last), max_error=report.max_error)
            return MoveResult("ok", status=0), result
        except (TypeError, ValueError, OverflowError, OSError) as exc:
            return MoveResult("error", detail=f"physical station transport failed: {exc}"), {}


def reset_sessions():
    """Release all cached native handles."""
    with _lock:
        _release_all_locked()


def _reset_for_tests(cdll_factory=None):
    global _signature, _binding_cache, _backend_detail, _cdll_factory
    with _lock:
        _release_all_locked()
        _signature = None
        _binding_cache = None
        _backend_detail = "not checked"
        _cdll_factory = ctypes.CDLL if cdll_factory is None else cdll_factory


# Exact Join is an additive ABI-4 candidate. Python only transports SDK bytes and
# native provenance; it never infers adjacency or substitutes Python sewing.
CAP_JOIN_EXACT = 1 << 9
CAP_CAP_EXACT = 1 << 10


class JoinReport(ctypes.Structure):
    _fields_ = [("struct_size", ctypes.c_uint32), ("version", ctypes.c_uint32),
                ("status", ctypes.c_int32), ("input_count", ctypes.c_uint32),
                ("group_count", ctypes.c_uint32),
                ("offsets", ctypes.c_uint32 * 257),
                ("members", ctypes.c_uint32 * 256),
                ("closed", ctypes.c_uint32 * 256)]


def cap_exact_available():
    with _lock:
        binding = _load_locked()
        return (binding is not None
                and bool(int(binding.library.narwhal_geometry_core_capabilities()) & CAP_CAP_EXACT)
                and hasattr(binding.library, "narwhal_geometry_core_cap_exact_v1")
                and hasattr(binding.library, "narwhal_geometry_core_verify_cap_v1")
                and hasattr(binding.library, "narwhal_geometry_core_nurbs_convert_seam_safe_v1"))


def join_exact_available():
    with _lock:
        binding = _load_locked()
        return (binding is not None
                and bool(int(binding.library.narwhal_geometry_core_capabilities()) & CAP_JOIN_EXACT)
                and hasattr(binding.library, "narwhal_geometry_core_join_mapped_v1")
                and hasattr(binding.library, "narwhal_geometry_core_verify_join_v1"))


def _join_failure(status):
    return MoveResult("refused" if status == STATUS_POLICY_REFUSED else "error",
                      status=status, detail=(
                          "exact Join refused unsafe/unsupported topology, orientation, trim change, "
                          "source tolerance/feature-scale budget, resource limits, disconnected input shell, or snapshot binding"
                          if status == STATUS_POLICY_REFUSED else
                          f"exact Join native transport/input failure ({status})"))


def join_exact(data, tolerance):
    """Return (outcome, [(input_indices, closed)]); membership is native, not spatial."""
    with _lock:
        if not join_exact_available():
            return MoveResult("unavailable", detail="native exact Join mapped/verification capability unavailable"), ()
        try:
            data = bytes(data)
            if not data or len(data) > MAX_BUFFER_BYTES:
                return _join_failure(-2), ()
            fn = _load_locked().library.narwhal_geometry_core_join_mapped_v1
            fn.argtypes = [_ByteP, ctypes.c_size_t, ctypes.c_double,
                           _ByteP, ctypes.c_size_t, ctypes.POINTER(JoinReport)]
            fn.restype = ctypes.c_int64
            source = (ctypes.c_ubyte * len(data)).from_buffer_copy(data)
            info = JoinReport()
            required = int(fn(source, len(data), tolerance, None, 0, ctypes.byref(info)))
            if required <= 0 or required > MAX_BUFFER_BYTES:
                return _join_failure(required), ()
            if (info.struct_size != ctypes.sizeof(JoinReport) or info.version != 1
                    or info.status != 0 or not 1 <= info.group_count <= info.input_count <= 256):
                return MoveResult("error", detail="exact Join report layout/count mismatch"), ()
            queried = bytes(info)
            output = (ctypes.c_ubyte * required)()
            written = int(fn(source, len(data), tolerance, output, required, ctypes.byref(info)))
            if written != required or bytes(info) != queried:
                return MoveResult("error", status=written, detail="exact Join output/provenance changed between passes"), ()
            groups = tuple((tuple(info.members[info.offsets[i]:info.offsets[i + 1]]),
                            bool(info.closed[i])) for i in range(info.group_count))
            return MoveResult("ok", data=bytes(output), status=0), groups
        except (TypeError, ValueError, OverflowError, OSError) as exc:
            return MoveResult("error", detail=f"exact Join transport failed: {exc}"), ()


CAP_RECIPE_REPLAY = 1 << 11
STATUS_RECIPE_REFUSED = -10


def recipe_replay_available():
    with _lock:
        binding = _load_locked()
        return (binding is not None
                and bool(int(binding.library.narwhal_geometry_core_capabilities()) & CAP_RECIPE_REPLAY)
                and hasattr(binding.library, "narwhal_geometry_core_recipe_replay_v1"))


def replay_recipe(recipe_json, *, supervised=False, in_worker=False):
    """Rebuild a persisted recipe tree natively; returns MoveResult with exact BinTools bytes.

    Recipe parsing, validation and the construction order are Rust-owned; OCCT runs in the
    native adapter. A kind native replay does not carry yet is "refused" with its name.
    `supervised=True` only inside a memory/time-supervised worker (cap_worker): exact Cap
    closure (cap trees, tapered extrusions) is refused otherwise. `in_worker=True` when the
    caller IS that worker (no worker transport is reproduced).
    """
    with _lock:
        if not recipe_replay_available():
            return MoveResult("unavailable", detail="native recipe replay capability unavailable")
        try:
            data = recipe_json.encode("utf-8") if isinstance(recipe_json, str) else bytes(recipe_json)
            if not data or len(data) > MAX_BUFFER_BYTES:
                return MoveResult("error", status=-2, detail="recipe exceeds transport budget")
            fn = _load_locked().library.narwhal_geometry_core_recipe_replay_v1
            fn.argtypes = [_ByteP, ctypes.c_size_t, ctypes.c_uint32, _ByteP, ctypes.c_size_t,
                           _ByteP, ctypes.c_size_t]
            fn.restype = ctypes.c_int64
            source = (ctypes.c_ubyte * len(data)).from_buffer_copy(data)
            detail = (ctypes.c_ubyte * 1024)()
            flags = (1 if supervised else 0) | (2 if in_worker else 0)
            required = int(fn(source, len(data), flags, None, 0, detail, len(detail)))
            if required <= 0:
                message = bytes(detail).split(b"\0", 1)[0].decode("utf-8", "replace")
                return MoveResult("refused" if required == STATUS_RECIPE_REFUSED else "error",
                                  status=required, detail=message)
            if required > MAX_BUFFER_BYTES:
                return MoveResult("error", status=-2, detail="replayed shape exceeds transport budget")
            output = (ctypes.c_ubyte * required)()
            written = int(fn(source, len(data), flags, output, required, detail, len(detail)))
            if written != required:
                return MoveResult("error", status=written, detail="native replay output changed between passes")
            return MoveResult("ok", data=bytes(output), status=0)
        except (TypeError, ValueError, OverflowError, OSError) as exc:
            return MoveResult("error", detail=f"native recipe replay transport failed: {exc}")


#: The batch did not run this recipe; replay it on its own.
STATUS_REPLAY_DEFERRED = -11


def replay_recipes(recipes, threads, keep_bytes):
    """Replay independent recipes (JSON text) on up to `threads` native threads.

    One MoveResult per recipe, in order: the bytes `replay_recipe` returns for it, or why it
    has none (`STATUS_REPLAY_DEFERRED`: not run here, for the whole list when the library has
    no batch). Which recipes may run beside each other is decided natively. Transport only.
    """
    recipes = [recipe.encode("utf-8") for recipe in recipes]
    deferred = MoveResult("refused", status=STATUS_REPLAY_DEFERRED, detail="not replayed in a batch")
    with _lock:
        library = _load_locked().library if recipe_replay_available() else None
        start = getattr(library, "narwhal_geometry_core_recipe_replay_batch_v1", None)
        if start is None or not recipes:
            return [deferred] * len(recipes)
        item = library.narwhal_geometry_core_recipe_replay_batch_item_v1
        free = library.narwhal_geometry_core_recipe_replay_batch_free_v1
        start.argtypes = [ctypes.POINTER(ctypes.c_char_p), ctypes.POINTER(ctypes.c_size_t),
                          ctypes.c_size_t, ctypes.c_uint32, ctypes.c_size_t]
        start.restype = ctypes.c_void_p
        item.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t,
                         ctypes.c_char_p, ctypes.c_size_t]
        item.restype = ctypes.c_int64
        free.argtypes, free.restype = [ctypes.c_void_p], None
        count = len(recipes)
        batch = start((ctypes.c_char_p * count)(*recipes),
                      (ctypes.c_size_t * count)(*map(len, recipes)), count, threads, keep_bytes)
        if not batch:
            return [deferred] * count
        try:
            results, detail = [], ctypes.create_string_buffer(1024)
            for index in range(count):
                size = int(item(batch, index, None, 0, detail, len(detail)))
                if size > 0:
                    output = (ctypes.c_ubyte * size)()
                    size = int(item(batch, index, output, size, detail, len(detail)))
                results.append(
                    MoveResult("ok", data=bytes(output), status=0) if size > 0 else
                    MoveResult("refused" if size in (STATUS_RECIPE_REFUSED, STATUS_REPLAY_DEFERRED)
                               else "error", status=size,
                               detail=detail.value.decode("utf-8", "replace")))
            return results
        finally:
            free(batch)


def resolve_edge_targets_available():
    with _lock:
        binding = _load_locked()
        return (binding is not None
                and bool(int(binding.library.narwhal_geometry_core_capabilities()) & CAP_RECIPE_REPLAY)
                and hasattr(binding.library, "narwhal_geometry_core_resolve_edge_targets_v1"))


def resolve_edge_targets(brep, targets_json, count):
    """Resolve persisted edge_targets signatures on exact BinTools bytes via recipe_bevels.rs."""
    with _lock:
        if not resolve_edge_targets_available():
            return MoveResult("unavailable", detail="native edge target resolution capability unavailable")
        try:
            data = bytes(brep)
            if not data or len(data) > MAX_BUFFER_BYTES:
                return MoveResult("error", status=-2, detail="BRep input exceeds transport budget")
            payload = targets_json.encode("utf-8") if isinstance(targets_json, str) else bytes(targets_json)
            if not payload or len(payload) > MAX_BUFFER_BYTES:
                return MoveResult("error", status=-2, detail="edge_targets payload exceeds transport budget")
            expected = int(count)
            if expected < 0 or expected > MAX_BUFFER_BYTES // ctypes.sizeof(ctypes.c_uint64):
                return MoveResult("error", status=-1, detail="invalid edge target count")
            fn = _load_locked().library.narwhal_geometry_core_resolve_edge_targets_v1
            fn.argtypes = [_ByteP, ctypes.c_size_t, _ByteP, ctypes.c_size_t,
                           ctypes.POINTER(ctypes.c_uint64), ctypes.c_size_t,
                           _ByteP, ctypes.c_size_t]
            fn.restype = ctypes.c_int64
            brep_buf = (ctypes.c_ubyte * len(data)).from_buffer_copy(data)
            json_buf = (ctypes.c_ubyte * len(payload)).from_buffer_copy(payload)
            detail = (ctypes.c_ubyte * 1024)()
            out = (ctypes.c_uint64 * expected)() if expected > 0 else None
            written = int(fn(brep_buf, len(data), json_buf, len(payload),
                             out, expected, detail, len(detail)))
            if written < 0:
                message = bytes(detail).split(b"\0", 1)[0].decode("utf-8", "replace")
                return MoveResult("refused" if written == STATUS_RECIPE_REFUSED else "error",
                                  status=written, detail=message)
            if written != expected:
                return MoveResult("error", status=written,
                                  detail="native edge target resolution count mismatch")
            return MoveResult("ok", data=[int(out[i]) for i in range(written)], status=0)
        except (TypeError, ValueError, OverflowError, OSError) as exc:
            return MoveResult("error", detail=f"native edge target resolution transport failed: {exc}")


CAP_STEP_EXPORT = 1 << 12


def step_export_available():
    with _lock:
        binding = _load_locked()
        return (binding is not None
                and bool(int(binding.library.narwhal_geometry_core_capabilities()) & CAP_STEP_EXPORT)
                and hasattr(binding.library, "narwhal_geometry_core_step_export_v1"))


def export_step(brep, unit="MM"):
    """Exact BinTools bytes -> STEP file bytes (AsIs: analytic faces stay analytic)."""
    with _lock:
        if not step_export_available():
            return MoveResult("unavailable", detail="native STEP export capability unavailable")
        try:
            data = bytes(brep)
            if not data or len(data) > MAX_BUFFER_BYTES:
                return MoveResult("error", status=-2, detail="STEP export input exceeds transport budget")
            fn = _load_locked().library.narwhal_geometry_core_step_export_v1
            fn.argtypes = [_ByteP, ctypes.c_size_t, ctypes.c_char_p, _ByteP, ctypes.c_size_t]
            fn.restype = ctypes.c_int64
            source = (ctypes.c_ubyte * len(data)).from_buffer_copy(data)
            name = str(unit).encode("ascii")
            required = int(fn(source, len(data), name, None, 0))
            if required <= 0 or required > MAX_BUFFER_BYTES:
                return MoveResult("error", status=required, detail=f"native STEP export failed ({required})")
            output = (ctypes.c_ubyte * required)()
            written = int(fn(source, len(data), name, output, required))
            if written != required:
                return MoveResult("error", status=written, detail="native STEP output changed between passes")
            return MoveResult("ok", data=bytes(output), status=0)
        except (TypeError, ValueError, OverflowError, OSError, UnicodeEncodeError) as exc:
            return MoveResult("error", detail=f"native STEP export transport failed: {exc}")
