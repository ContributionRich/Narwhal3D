"""Package only a source-bound, runtime-qualified document observer pair.

No builds or native imports on the assembly host. The qualified runtime tests run
before this step; existing platform ELF/runtime gates remain mandatory afterward.
"""
from __future__ import annotations

import hashlib
import json
from pathlib import Path
import shutil

_HOSTS = {
    'linux-x86_64': 'd5fed4447838a0645bfc82cf6ccc684e1c6ca6d4568533e044adf9754de169d4',
    'windows-x86_64': '1b59225812361ffd89e48eb1caf64a9f505aa1613da2058479b0b766fa976ce7',
}
_SNAPSHOT_HOST = '6a6f8e6df1e62a1ff77275ba74b53a4113a55ed23e697404b8e1f29dbb1df98f'


def selected_host(platform, sdk_source):
    if sdk_source == 'stock':
        return _HOSTS[platform]
    if sdk_source == 'snapshot' and platform == 'linux-x86_64':
        return _SNAPSHOT_HOST
    raise ValueError('unsupported explicit SDK source/platform; no fallback')


_SDIST = '8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a'
_LIBRARY = {'linux-x86_64': '_narwhal_document_observer.so', 'windows-x86_64': '_narwhal_document_observer.pyd'}
_CORE = {'linux-x86_64': 'libnarwhal_application_core.so', 'windows-x86_64': 'narwhal_application_core.dll'}


def digest(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


_LIFETIME_CHECKS = {
    'control': 'GREEN', 'history': 'GREEN', 'observer': 'GREEN',
    'loader': 'GREEN', 'registry': 'GREEN', 'unload': 'GREEN',
    'capability': 'GREEN', 'mutation-retention': 'RED',
    'mutation-premature': 'RED', 'mutation-copy': 'RED', 'mutation-unload': 'RED',
}


def validate_lifetime(record, actual, platform, *, sdk_source='stock'):
    """Assembly is pure Python; mirror the runtime's source-bound opt-in gate.

    Absence is deliberately conservative. A supplied invalid proof is an assembly
    error, never silently stripped or promoted. Windows lifetime is not qualified.
    """
    if 'master_lifetime' not in record:
        return
    proof = record['master_lifetime']
    expected = dict(abi=1, platform=platform, library_sha256=actual,
                    host_sha256=selected_host(platform, sdk_source), source_sha256=record['source_sha256'],
                    loader_sha256=record['integration']['loader_sha256'],
                    checks=_LIFETIME_CHECKS)
    if (platform != 'linux-x86_64' or not isinstance(proof, dict)
            or any(proof.get(key) != value for key, value in expected.items())):
        raise ValueError('invalid or unsupported master lifetime qualification proof')


def validate(source_root, native_directory, platform, *, observer_directory=None, core_path=None, sdk_source='stock'):
    if platform not in _HOSTS:
        raise ValueError(f'document observer pair is not runtime-qualified for {platform}; no incomplete package may be assembled')
    host_hash = selected_host(platform, sdk_source)
    directory = Path(observer_directory) if observer_directory is not None else Path(native_directory) / 'document-observer'
    library = directory / _LIBRARY[platform]
    receipt = directory / 'build.json'
    if directory.is_symlink() or not directory.is_dir():
        raise ValueError('qualified document-observer directory is required')
    for path in (library, receipt):
        if not path.is_file() or path.is_symlink():
            raise ValueError(f'missing regular document observer input: {path.name}')
    if receipt.stat().st_size > 4 * 1024 * 1024:
        raise ValueError('observer receipt exceeds bound')
    record = json.loads(receipt.read_text())
    actual = digest(library)
    if record.get('upstream_sdist_sha256') != _SDIST or record.get('host', {}).get('sha256') != host_hash:
        raise ValueError('observer dependency/host pair is not qualified')
    if not any(item.get('label') in ('control', 'restored') and item.get('status') == 'GREEN'
               and item.get('sha256') == actual for item in record.get('entries', [])):
        raise ValueError('observer binary does not match a qualified control')
    integration = record.get('integration', {})
    if any(integration.get(name, {}).get('status') != 'GREEN' for name in ('loader', 'registry')):
        raise ValueError('observer integration qualification missing')
    expected = (
        ('source_sha256', record, 'native/document_observer/observer.cpp'),
        ('adapter_sha256', integration, 'narwhal3d/native_object_registry.py'),
        ('loader_sha256', integration, 'narwhal3d/native_document_observer.py'),
    )
    for key, fields, relative in expected:
        if fields.get(key) != digest(Path(source_root) / relative):
            raise ValueError(f'observer qualified source mismatch: {relative}')
    core = Path(core_path) if core_path is not None else Path(native_directory) / _CORE[platform]
    if not core.is_file() or core.is_symlink() or integration.get('core_sha256') != digest(core):
        raise ValueError('observer/application-core pair differs from qualified inputs')
    validate_lifetime(record, actual, platform, sdk_source=sdk_source)
    if 'compact' in record:
        proof = record['compact']
        paths = ['native/document_observer/observer.cpp',
                 'native/application_core/Cargo.toml', 'native/application_core/Cargo.lock',
                 'native/command_core/Cargo.toml', 'native/pure_core/Cargo.toml',
                 'native/application_core/include/narwhal_application_core.h',
                 'narwhal3d/native_document_observer.py', 'narwhal3d/native_object_registry.py',
                 'narwhal3d/document_object_registry.py', 'narwhal3d/model.py',
                 'narwhal3d/native_document_session.py']
        # The proof's map is the qualified declared closure (stray files are not in it);
        # the Rust stager recomputes it exactly. Here: fixed inputs plus core sources only.
        listed = proof.get('sources') if isinstance(proof, dict) else None
        if not isinstance(listed, dict) or not set(paths) <= set(listed) or any(
                path not in paths and not (path.endswith('.rs') and any(
                    path.startswith(f'native/{crate}/src/') for crate in ('application_core', 'command_core', 'pure_core')))
                for path in listed):
            raise ValueError('invalid compact proof source closure')
        paths = list(listed)
        expected = dict(version=1, resource_contract='explicit-opt-in-cooperative-sdk-v1',
                        observer_sha256=actual, core_sha256=digest(core),
                        sources={path: digest(Path(source_root) / path) for path in paths})
        if platform != 'linux-x86_64' or proof != expected:
            raise ValueError('invalid compact source-qualified observer/core pair')
    return library, record


def stage(source_root, native_directory, app_root, platform, *, observer_directory=None, core_path=None, sdk_source='stock'):
    library, record = validate(source_root, native_directory, platform,
                               observer_directory=observer_directory, core_path=core_path, sdk_source=sdk_source)
    destination = Path(app_root) / 'narwhal3d/native/document-observer'
    if destination.exists():
        raise ValueError('observer package destination already exists')
    destination.mkdir(parents=True)
    shutil.copy2(library, destination / library.name)
    # Keep relocation-safe qualification fields; do not ship private scratch paths
    # or the full third-party source inventory as an application runtime dependency.
    compact = {key: record[key] for key in ('upstream_sdist_sha256', 'source_sha256', 'integration')}
    if 'compact' in record:
        compact['compact'] = record['compact']
    if 'master_lifetime' in record:
        proof = record['master_lifetime']
        compact['master_lifetime'] = {key: proof[key] for key in (
            'abi', 'platform', 'library_sha256', 'host_sha256', 'source_sha256',
            'loader_sha256', 'checks')}
    compact['host'] = {key: record['host'][key] for key in ('version', 'sha256', 'cache_tag', 'soabi')}
    compact['entries'] = [{key: item[key] for key in ('label', 'status', 'sha256')} for item in record['entries']]
    (destination / 'build.json').write_text(json.dumps(compact, sort_keys=True, indent=2) + '\n')
    return {'sha256': digest(library), 'qualification': 'paired runtime/source qualification; not a new release approval'}
