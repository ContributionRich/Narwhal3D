"""Qualified read-only document observation and synchronous native ownership glue.

Legacy NWOBS01 limits remain the default/platform-unqualified compact contract.
Compact NWWIT01 is the Linux default (see compact_requested) and requires a
source-qualified Linux core pair;
NWWIT01 failures never retry legacy serialization. SDK budgets are cooperative, not
hard allocation/latency isolation. Python only admits/loads host binaries and pins
PyCapsule/ctypes owners; Rust owns validation, witnesses, registry and Undo state.
No automatic build, install, geometry engine or archive decoding.
"""
from __future__ import annotations

import ctypes
import hashlib
import importlib.util
import json
import os
import platform
import re
import sys
import sysconfig
import threading
from collections.abc import Callable
from pathlib import Path
from types import ModuleType

import rhino3dm as r3
import rhino3dm._rhino3dm as host

_MODULE = '_narwhal_document_observer'
_SDIST = '8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a'
# MEASURED: installed extension is byte-identical to the official8.35.0 CPython313
# manylinux x86_64 wheel (wheel SHA256783db09d...61229c7a4). The Windows entry is the
# cp313-win_amd64 host extension from the pinned 8.35.0 wheel. Other pairs must qualify.
_HOSTS = {
    'linux-x86_64': 'd5fed4447838a0645bfc82cf6ccc684e1c6ca6d4568533e044adf9754de169d4',
    'windows-x86_64': '1b59225812361ffd89e48eb1caf64a9f505aa1613da2058479b0b766fa976ce7',
}
# OURS: installer marker is explicit selection, not a runtime qualification claim.
# Keep stock pins independent; snapshot selection never falls back to stock.
_SNAPSHOT = {
    'module_sha256': '6a6f8e6df1e62a1ff77275ba74b53a4113a55ed23e697404b8e1f29dbb1df98f',
    'wheel_sha256': 'fdc2e992adbe9924afd6f8a70746855c6c547ceee6f058276bc58d9003888334',
    'receipt_sha256': '5958200bf8fdd9a6ccd79b4eac3a7f3793414a726878095a9ab466918226eb13',
}
_LIBRARY_SUFFIX = {'linux-x86_64': '.so', 'windows-x86_64': '.pyd'}
_LOCK = threading.RLock()
_loaded: tuple[str, ModuleType] | None = None


class ObservationUnavailable(RuntimeError):
    pass


def _sha(path: str | Path) -> str:
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def _unique(pairs: list[tuple[str, object]]) -> dict[str, object]:
    value: dict[str, object] = {}
    for key, item in pairs:
        if key in value:
            raise ObservationUnavailable('duplicate qualification receipt field')
        value[key] = item
    return value


def _selected_hosts(tag):
    """Read only the marker beside the imported SDK, never a scratch search path."""
    if not isinstance(host.__file__, str):
        raise ObservationUnavailable('rhino3dm extension path unavailable')
    marker = Path(host.__file__).resolve().parent.parent / '.narwhal-sdk-source.json'
    if not marker.exists():
        return _HOSTS  # Existing explicit stock baseline remains supported.
    try:
        if marker.is_symlink() or marker.stat().st_size > 16384:
            raise ValueError('invalid SDK marker')
        selected = json.loads(marker.read_text(), object_pairs_hook=_unique)
        if not isinstance(selected, dict):
            raise ValueError('SDK marker must be an object')
        if selected.get('sdk_source') == 'stock-unpatched-baseline':
            if selected.get('module_sha256') != _HOSTS.get(tag):
                raise ValueError('stock SDK marker drift')
            return _HOSTS
        expected = dict(_SNAPSHOT, schema=1, sdk_source='local-built-snapshot',
                        platform='linux-x86_64', legacy_evidence=False,
                        runtime_qualified=False)
        if tag != 'linux-x86_64' or selected != expected:
            raise ValueError('snapshot SDK marker drift or unsupported platform')
        return {tag: _SNAPSHOT['module_sha256']}
    except (OSError, ValueError, TypeError) as error:
        raise ObservationUnavailable('explicit pinned SDK selection required') from error


def _platform_tag() -> str:
    system = 'windows' if sys.platform == 'win32' else sys.platform
    machine = platform.machine().lower()
    return f"{system}-{'x86_64' if machine == 'amd64' else machine}"


def load_observer() -> Observer:
    """Load a qualified installed pair; never search scratch directories or build."""
    root = Path(__file__).resolve().parents[1]
    tag = _platform_tag()
    suffix = _LIBRARY_SUFFIX.get(tag)
    if suffix is None:
        raise ObservationUnavailable('qualified native document observer is not installed')
    for directory in (root / 'narwhal3d/native/document-observer',
                      root / 'artifacts/document-observer' / tag):
        library = directory / f'_narwhal_document_observer{suffix}'
        receipt = directory / 'build.json'
        if library.exists() or receipt.exists():
            return load_candidate(library, receipt)
    raise ObservationUnavailable('qualified native document observer is not installed')


def _lifetime_allowed(evidence, digest, tag):
    """Separate opt-in admission: ordinary observer receipts never enable cleanup.

    Windows retains conservative strong ownership until its own pinned-runtime
    lifetime qualification exists. A MinGW object probe is not that qualification.
    """
    if tag != 'linux-x86_64':
        return False
    proof = evidence.get('master_lifetime')
    if not isinstance(proof, dict):
        return False
    expected = {
        'control': 'GREEN', 'history': 'GREEN', 'observer': 'GREEN',
        'loader': 'GREEN', 'registry': 'GREEN', 'unload': 'GREEN',
        'capability': 'GREEN', 'mutation-retention': 'RED',
        'mutation-premature': 'RED', 'mutation-copy': 'RED', 'mutation-unload': 'RED',
    }
    root = Path(__file__).resolve().parents[1]
    try:
        return (proof.get('abi') == 1 and proof.get('platform') == tag
                and proof.get('library_sha256') == digest
                and proof.get('native_abi_sha256') is not None
                and any(e.get('native_abi_sha256') == proof['native_abi_sha256']
                        and e.get('sha256') == digest and e.get('status') == 'GREEN'
                        and e.get('label') in ('control', 'restored')
                        for e in evidence.get('entries', ()))
                and proof.get('host_sha256') == _selected_hosts(tag)[tag]
                and proof.get('source_sha256') == evidence.get('source_sha256')
                and proof.get('source_sha256') == _sha(root / 'native/document_observer/observer.cpp')
                and proof.get('loader_sha256') == _sha(__file__)
                and proof.get('checks') == expected)
    except OSError:
        return False


def load_candidate(library: str | Path, receipt: str | Path) -> Observer:
    """Admit one explicitly selected tested binary pair.

    A receipt is local build evidence, not a signature against a malicious user.
    Refuse before loading C++ on a different host binary, ABI or candidate hash.
    """
    global _loaded
    with _LOCK:
        library, receipt = Path(library).resolve(), Path(receipt).resolve()
        try:
            tag = _platform_tag()
            # Local selection preserves the independent stock platform table.
            _HOSTS = _selected_hosts(tag)
            if tag not in _HOSTS:
                raise ObservationUnavailable('native document observer is not qualified for this platform')
            if receipt.stat().st_size > 4 * 1024 * 1024:
                raise ObservationUnavailable('qualification receipt too large')
            evidence = json.loads(receipt.read_text(), object_pairs_hook=_unique)
            runtime = evidence['host']
            host_path = host.__file__
            if not isinstance(host_path, str):
                raise ObservationUnavailable('rhino3dm extension path unavailable')
            if (evidence['upstream_sdist_sha256'] != _SDIST or getattr(r3, '__version__', None) != '8.35.0'
                    or runtime['version'] != getattr(r3, '__version__', None)
                    or runtime['cache_tag'] != sys.implementation.cache_tag
                    or runtime['soabi'] != sysconfig.get_config_var('SOABI')
                    or runtime['sha256'] != _HOSTS[tag] or _sha(host_path) != _HOSTS[tag]):
                raise ObservationUnavailable('unqualified rhino3dm binary/ABI pair')
            expected = _sha(library)
            native_digest = (_sha(library.with_name('libnarwhal_document_observer.so'))
                             if tag == 'linux-x86_64' else None)
            controls = [entry for entry in evidence['entries'] if entry['label'] in ('control', 'restored')
                        and entry['status'] == 'GREEN' and entry['sha256'] == expected
                        and (native_digest is None or entry.get('native_abi_sha256') == native_digest)]
            if not controls:
                raise ObservationUnavailable('observer does not match a qualified control')
            if _loaded is not None:
                digest, loaded_native, module = _loaded
                if digest != expected or loaded_native != native_digest:
                    raise ObservationUnavailable('different observer already loaded; use a fresh process')
                return Observer(module, lifetime=_lifetime_allowed(evidence, expected, tag),
                                evidence=evidence, digest=expected)
            if _MODULE in sys.modules:
                raise ObservationUnavailable('observer was loaded outside the qualified boundary')
            spec = importlib.util.spec_from_file_location(_MODULE, library)
            if spec is None or spec.loader is None:
                raise ObservationUnavailable('observer extension cannot be loaded')
            module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
            if not all(callable(getattr(module, name, None)) for name in ('observe', 'index', 'masters', 'copy_attributes', 'object_count')):
                raise ObservationUnavailable('observer entry point missing')
            sys.modules[_MODULE] = module
            _loaded = (expected, native_digest, module)
            return Observer(module, lifetime=_lifetime_allowed(evidence, expected, tag),
                            evidence=evidence, digest=expected)
        except ObservationUnavailable:
            raise
        except (OSError, ValueError, KeyError, TypeError, ImportError) as error:
            raise ObservationUnavailable('valid qualified observer pair required') from error


class MasterLifetime:
    """Opaque host ownership glue; no geometry, timeline or eviction policy here."""

    def __init__(self, module):
        self.bind = module.lease_bind
        self.key = module.lease_key
        self.unbind = module.lease_unbind
        self.hold = module.lease_hold
        self.hold_key = module.lease_hold_key
        self.drain = module.lease_drain
        self.file_owner = module.file_owner
        self.stats = module.lease_stats


class Observer:
    def __init__(self, module: ModuleType, *, lifetime=False, evidence=None, digest=None) -> None:
        self._module = module
        self._evidence = evidence
        self._digest = digest
        self._compact_provider = None
        self._digest_provider = None   # legacy route: digests only fields past 16 MiB
        self._digest_refusal = 'no application core bound'
        self._observe: Callable[[r3.File3dm], bytes] = module.observe
        self._index: Callable[[r3.File3dm], bytes] = module.index
        self._masters = module.masters
        self._copy_attributes = module.copy_attributes
        self._object_count = module.object_count
        self._master_lifetime = None
        required = ('lease_bind', 'lease_key', 'lease_unbind', 'lease_hold',
                    'lease_hold_key', 'lease_drain', 'file_owner', 'lease_stats')
        if (lifetime and _platform_tag() == 'linux-x86_64'
                and all(callable(getattr(module, name, None)) for name in required)
                and callable(getattr(module, 'master_lifetime_abi', None))
                and module.master_lifetime_abi() == 1):
            self._master_lifetime = MasterLifetime(module)

    def bind_core(self, library):
        with _LOCK:
            self._bind_core(library)

    def _bind_core(self, library):
        """When compact is selected (compact_requested): pin the registry's already-loaded, source-qualified CDLL.

        The capsule is host glue, not provenance. Admission precedes pointer access.
        SDK duplication/deadlines remain cooperative, not allocator/latency quotas.
        """
        if not compact_requested():
            # Legacy NWOBS01 carries every field's bytes up to 16 MiB. A longer field is
            # carried as NWOBS02 length + SHA-256, which needs the same pinned runtime hash
            # and the same qualified pair proof as compact. Without them only such a field
            # refuses, by name, at observe(); the reason is kept for digest_status().
            if self._digest_provider is None:
                try:
                    if _platform_tag() != 'linux-x86_64':
                        raise ObservationUnavailable('runtime-hash spool NOT_QUALIFIED on this platform')
                    self._digest_provider = self._admit_provider(library)
                except ObservationUnavailable as error:
                    self._digest_refusal = str(error)
            return
        if self._compact_provider is not None:
            if self._compact_provider.library is not library:
                raise ObservationUnavailable('compact provider already bound to a different core')
            return
        if _platform_tag() != 'linux-x86_64':
            raise ObservationUnavailable('compact observation NOT_QUALIFIED on this platform')
        if os.environ.get('NARWHAL_DOCUMENT_MIRROR'):
            raise ObservationUnavailable('compact observation/document mirror pair NOT_QUALIFIED')
        self._compact_provider = self._admit_provider(library)

    def _admit_provider(self, library):
        """The pinned runtime-hash provider of a source- or package-qualified pair."""
        proof = (self._evidence or {}).get('compact')
        root = Path(__file__).resolve().parents[1]
        # A checkout carries native/ sources and must prove them; a release package
        # ships none and must carry the staging-time binary proof. Never optional.
        packaged = not (root / 'native').exists()
        refusal = ('package-qualified compact observer/core pair required' if packaged
                   else 'source-qualified compact observer/core pair required')
        try:
            if (type(library) is not ctypes.CDLL or not isinstance(proof, dict)
                    or proof.get('version') != 1
                    or proof.get('resource_contract') != 'explicit-opt-in-cooperative-sdk-v1'
                    or proof.get('observer_sha256') != self._digest
                    or proof.get('native_abi_sha256') != _sha(Path(self._module.__file__).with_name('libnarwhal_document_observer.so'))
                    or not callable(getattr(self._module, 'observe_compact', None))):
                raise ObservationUnavailable(refusal)
            core = _loaded_core_sha(library)
            if proof.get('core_sha256') != core or not (
                    _packaged_proof(root, proof, self._evidence.get('compact_package'), self._digest, core)
                    if packaged else
                    proof.get('sources') == {path: _sha(root / path) for path in compact_sources(root)}):
                raise ObservationUnavailable(refusal)
            return _CompactProvider(library)
        except (OSError, AttributeError, TypeError, ValueError) as error:
            raise ObservationUnavailable(refusal) from error

    def digest_status(self):
        return {'available': self._digest_provider is not None,
                'reason': ('fields past 16 MiB carried as NWOBS02 SHA-256' if self._digest_provider
                           else f'NOT_AVAILABLE: {self._digest_refusal}; a field past 16 MiB refuses')}

    def compact_status(self):
        return {'available': self._compact_provider is not None,
                'contract': ('explicit-opt-in-cooperative-sdk-v1' if self._compact_provider else
                             'NOT_QUALIFIED: legacy archive limits; compact disabled'),
                'hard_resource_isolation': False}

    def master_lifetime(self):
        """None means retain strong masters and never activate native cleanup."""
        return self._master_lifetime

    def master_lifetime_status(self):
        return {'available': self._master_lifetime is not None,
                'platform': _platform_tag(),
                'reason': ('qualified pinned Linux wheel' if self._master_lifetime is not None
                           else 'NOT_QUALIFIED: conservative strong master ownership')}

    def index(self, file: r3.File3dm) -> bytes:
        if type(file) is not r3.File3dm:
            raise TypeError('observer requires an exact rhino3dm File3dm')
        data = self._index(file)
        if type(data) is not bytes or not 12 <= len(data) <= 128 * 1024 * 1024 or data[:8] != b'NWIDX02\0':
            raise ObservationUnavailable('malformed native index reply')
        return data

    def masters(self, file: r3.File3dm, ids) -> bytes:
        """NWIDX02 rows (master keys) for just the named objects in `file` (A1 step 4)."""
        if r3.File3dm is not type(file):
            raise TypeError('observer requires an exact rhino3dm File3dm')
        data = self._masters(file, tuple(map(str, ids)))
        if type(data) is not bytes or not 12 <= len(data) <= 128 * 1024 * 1024 or data[:8] != b'NWIDX02\0':
            raise ObservationUnavailable('malformed native masters reply')
        return data

    def object_count(self, file: r3.File3dm) -> int:
        """Object rows an observation lists: model geometry. ``len(file.Objects)`` also
        counts render lights, which are not rows (see observer.cpp). The native entry
        refuses anything but a compatible File3dm."""
        return self._object_count(file)

    def copy_attributes(self, file, object_id, holder):
        if type(file) is not r3.File3dm or type(holder) is not r3.File3dm or file is holder:
            raise TypeError('source document and separate attribute holder required')
        return self._copy_attributes(file, str(object_id), holder)

    def observe(self, file: r3.File3dm) -> bytes:
        if type(file) is not r3.File3dm:
            raise TypeError('observer requires an exact rhino3dm File3dm, not a conduit proxy')
        # The local owner pins CDLL, native pointers, table and capsule name even
        # if a host callback retires the observer during this synchronous call.
        provider = self._compact_provider
        if provider is None and compact_requested():
            raise ObservationUnavailable('compact requested but core not admitted')
        if provider is not None:
            data = self._module.observe_compact(file, provider.capsule)
            if (type(data) is not bytes or not 20 <= len(data) <= 32 * 1024 * 1024
                    or data[:8] != b'NWWIT01\0'):
                raise ObservationUnavailable('malformed native compact observation reply')
            return data  # Failure never retries legacy serialization.
        digest = self._digest_provider
        data = self._observe(file, digest.capsule) if digest is not None else self._observe(file)
        if (type(data) is not bytes or not 12 <= len(data) <= 128 * 1024 * 1024
                or data[:8] not in (b'NWOBS01\0', b'NWOBS02\0')):
            raise ObservationUnavailable('malformed native observation reply')
        # Structural/UUID/archive-field validation belongs to the Rust decoder.
        return data


def compact_requested() -> bool:
    """Compact NWWIT01 is the DEFAULT witness transport on Linux x86_64: SHA256 over the
    same canonical bytes as NWOBS01 (identical normalised witness), no 16 MiB per-object
    archive cap and O(rows) output. Windows keeps NWOBS01 and its caps (its spool is not
    qualified). The opt-in document mirror consumes NWOBS01 witnesses, so selecting it
    selects legacy explicitly. NARWHAL_COMPACT_OBSERVER=0/1 is an explicit override.
    A Linux default without a source-qualified proof refuses loudly (bind_core/observe);
    it never falls back to legacy."""
    explicit = os.environ.get('NARWHAL_COMPACT_OBSERVER')
    if explicit is not None:
        return explicit == '1'
    return _platform_tag() == 'linux-x86_64' and not os.environ.get('NARWHAL_DOCUMENT_MIRROR')


_COMPACT_FIXED = ('native/document_observer/observer.cpp',
                  'native/document_observer/Cargo.toml', 'native/document_observer/Cargo.lock',
                  'native/document_observer/build.rs', 'native/document_observer/native_sdk.cpp',
                  'native/document_observer/observer_abi.h', 'native/document_observer/src/lib.rs',
                  'native/application_core/Cargo.toml', 'native/application_core/Cargo.lock',
                  'native/command_core/Cargo.toml', 'native/pure_core/Cargo.toml',
                  'native/application_core/include/narwhal_application_core.h',
                  'narwhal3d/native_document_observer.py', 'narwhal3d/native_object_registry.py',
                  'narwhal3d/document_object_registry.py', 'narwhal3d/model.py',
                  'narwhal3d/native_document_session.py')
_MOD = re.compile(r'^[ \t]*((?:#\[[^\]]*\]\s*)*)(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;', re.M)
_PATH = re.compile(r'#\[path\s*=\s*"([^"]+)"\]')


def compact_sources(root):
    """Exact source closure for the admitted native pair and its host routing.

    Rust files are the crates' declared module trees from src/lib.rs (``mod x;`` and
    ``#[path]``), i.e. what rustc compiles. An undeclared stray .rs never changes it;
    any change to the tree is an edit of a hashed file. Mirrored by source_tools
    (windows_assemble::compact_closure). Unresolvable modules raise OSError.
    """
    root = Path(root)
    paths = list(_COMPACT_FIXED)
    for crate in ('application_core', 'command_core', 'pure_core'):
        seen, pending = set(), [root / 'native' / crate / 'src/lib.rs']
        while pending:
            path = pending.pop()
            if path in seen:
                continue
            seen.add(path)
            text = re.sub(r'//[^\n]*', '', path.read_text())
            base = path.parent if path.name in ('lib.rs', 'mod.rs') else path.parent / path.stem
            for attributes, name in _MOD.findall(text):
                explicit = _PATH.search(attributes)
                child = (path.parent / explicit.group(1) if explicit else
                         next((c for c in (base / f'{name}.rs', base / name / 'mod.rs') if c.is_file()),
                              base / f'{name}.rs'))
                if not child.is_file():
                    raise FileNotFoundError(f'undeclared compact module file: {child}')
                pending.append(child)
        paths.extend(sorted(str(path.relative_to(root)) for path in seen))
    return paths


def _sources_digest(sources):
    """Mirror of source_tools compact_sources_digest: SHA256(path NUL sha LF, sorted)."""
    return hashlib.sha256(b''.join(f'{path}\0{sources[path]}\n'.encode()
                                   for path in sorted(sources))).hexdigest()


def _packaged_proof(root, proof, package, digest, core):
    """Source-free package: the stager bound these binaries to the proven source digest;
    shipped glue inputs are re-hashed. Missing/foreign/other-build proofs refuse."""
    sources = proof.get('sources')
    return (isinstance(package, dict) and isinstance(sources, dict)
            and set(package) == {'version', 'observer_sha256', 'core_sha256', 'sources_sha256'}
            and package['version'] == 1 and package['observer_sha256'] == digest
            and package['core_sha256'] == core
            and all(type(value) is str for value in sources.values())
            and package['sources_sha256'] == _sources_digest(sources)
            and set(_COMPACT_FIXED) <= set(sources)
            and all(_sha(root / path) == value for path, value in sources.items()
                    if path.startswith('narwhal3d/')))


def _loaded_core_sha(library):
    """Bind pathname bytes to the *mapped* exports, not a replaced path's bytes.

    Linux process/ELF ownership glue. No symbol search or second CDLL is loaded.
    Local receipts are qualification evidence, not a hostile-process sandbox.
    """
    with Path(library._name).open('rb') as stream:
        stat = os.fstat(stream.fileno())
        mappings = Path('/proc/self/maps').read_text().splitlines()
        for name in ('narwhal_runtime_hash_abi', 'narwhal_runtime_hash_file_v1',
                     'narwhal_runtime_hash_bytes_v1'):
            address = ctypes.cast(getattr(library, name), ctypes.c_void_p).value
            admitted = False
            for line in mappings:
                fields = line.split(maxsplit=5)
                start, end = (int(value, 16) for value in fields[0].split('-'))
                if address is not None and start <= address < end:
                    # Btrfs maps exposes the backing-device number, whereas
                    # fstat exposes the subvolume's anonymous device. Compare
                    # the kernel's mapping pathname plus live inode instead.
                    mapped = os.readlink('/proc/self/map_files/' + fields[0])
                    admitted = ('x' in fields[1] and int(fields[4]) == stat.st_ino
                                and mapped == str(Path(library._name).resolve())
                                and os.stat(mapped).st_dev == stat.st_dev)
                    break
            if not admitted:
                raise ObservationUnavailable('compact core exports do not match mapped qualified file')
        return hashlib.file_digest(stream, 'sha256').hexdigest()


class _CompactProvider:
    """Unavoidable PyCapsule/ctypes ownership, no hashing or document policy."""
    def __init__(self, library):
        self.library = library
        abi_type = ctypes.CFUNCTYPE(ctypes.c_uint32)
        hash_type = ctypes.CFUNCTYPE(ctypes.c_int32, ctypes.c_size_t, ctypes.c_uint64,
                                   ctypes.POINTER(ctypes.c_ubyte), ctypes.c_size_t)
        bytes_type = ctypes.CFUNCTYPE(ctypes.c_int32, ctypes.c_void_p, ctypes.c_uint64,
                                      ctypes.POINTER(ctypes.c_ubyte), ctypes.c_size_t)
        class Table(ctypes.Structure):
            _fields_ = [('size', ctypes.c_uint32), ('version', ctypes.c_uint32),
                        ('abi', abi_type), ('file', hash_type), ('bytes', bytes_type)]
        self.table = Table(ctypes.sizeof(Table), 2,
                           abi_type(('narwhal_runtime_hash_abi', library)),
                           hash_type(('narwhal_runtime_hash_file_v1', library)),
                           bytes_type(('narwhal_runtime_hash_bytes_v1', library)))
        if self.table.abi() != 1:
            raise ObservationUnavailable('compact runtime hash ABI1 required')
        self.name = b'narwhal.runtime_hash.v1'
        create = ctypes.pythonapi.PyCapsule_New
        create.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_void_p]
        create.restype = ctypes.py_object
        self.capsule = create(ctypes.addressof(self.table), self.name, None)
