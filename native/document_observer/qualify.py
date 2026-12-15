#!/usr/bin/env python3
"""Observer build/mutation qualification; --stage-dev installs a qualified local pair.

Python orchestrates the external compiler and host tests; no geometry algorithms.
The caller supplies the hash-verified rhino3dm sdist tree. Linux builds against PIC
openNURBS archives with g++; Windows builds against MSVC /MD openNURBS and zlib
libraries inside a vcvars64 environment. Both run the same mutations and RED/GREEN rules.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import sys
from pathlib import Path
import subprocess
import tempfile
import tarfile

ROOT = Path(__file__).resolve().parents[2]
SOURCE = Path(__file__).with_name('observer.cpp')
TEST = ROOT / 'spike/test_document_registry_observer.py'
SDIST_SHA256 = '8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a'
WINDOWS = sys.platform == 'win32'
LINUX_LIBRARY = '_narwhal_document_observer.so'
WINDOWS_LIBRARY = '_narwhal_document_observer.pyd'
MUTATIONS = (
    ('omit-master-key', 'const auto key = master_key(*geometry);\n                blob(output, key.data(), key.size());',
     'u32(output, 0);', 'test_index_and_masters_carry_the_master_key_the_geometry_names'),
    ('master-key-case-sensitive', 'ON_wString::EqualOrdinal(entry.m_key, wanted, true)',
     'ON_wString::EqualOrdinal(entry.m_key, wanted, false)',
     'test_index_and_masters_carry_the_master_key_the_geometry_names'),
    ('masters-lists-everything', 'if (!seen.insert(id).second) continue;',
     'if (!seen.insert(id).second) {}', 'test_index_and_masters_carry_the_master_key_the_geometry_names'),
    ('omit-geometry', 'archive(output, *geometry, raw, fast_crc);', 'u32(output, 0);',
     'test_same_uuid_same_count_raw_replacement_detected'),
    ('omit-attributes', 'archive(output, *attributes, raw, fast_crc);', 'u32(output, 0);',
     'test_attributes_user_text_groups_and_plot_weight_roundtrip'),
    ('omit-name', '\n            blob(output, name.Array(), name_length);', 'u32(output, 0);',
     'test_unicode_name'),
    ('wrong-identity', '\n            append(output, id, 36);',
     'append(output, "00000000-0000-0000-0000-000000000001", 36);',
     'test_same_uuid_same_count_raw_replacement_detected'),
    ('lazy-solidity', 'if (auto* brep = dynamic_cast<ON_Brep*>(copy.get())) (void)brep->IsSolid();',
     '(void)copy;', 'test_lazy_open_brep_solidity_query_is_not_a_document_edit'),
    ('lazy-bounds', 'if (auto* brep = dynamic_cast<ON_Brep*>(copy.get())) (void)brep->BoundingBox();',
     '(void)copy;', 'test_lazy_brep_bounding_box_query_is_not_a_document_edit'),
    ('userdata-copy', 'target_attributes->MoveUserData(saved_userdata);', '(void)saved_userdata;',
     'test_complete_attribute_copy_is_detached'),
    ('copy-counter-witness', 'if (chunk.m_typecode == TCODE_OPENNURBS_CLASS_USERDATA_HEADER)', 'if (false)',
     'test_userdata_copy_counters_are_not_geometry_changes'),
    ('crc-witness', 'if (crc && chunk.m_end_offset >= crc)', 'if (false)',
     'test_userdata_copy_counters_are_not_geometry_changes'),
    ('light-refused', '\n        const unsigned count = model->ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry);',
     '\n        if (model->ActiveComponentCount(ON_ModelComponent::Type::RenderLight) != 0)'
     ' throw std::runtime_error("render-light observation not implemented yet");'
     '\n        const unsigned count = model->ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry);',
     'test_render_light_is_not_an_object_row'),
    ('compact-light-refused',
     '\n    const unsigned count = model.ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry);',
     '\n    if (model.ActiveComponentCount(ON_ModelComponent::Type::RenderLight) != 0)'
     ' throw std::runtime_error("render-light observation not implemented yet");'
     '\n    const unsigned count = model.ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry);',
     'test_compact_route_observes_a_render_light_document'),
    ('compact-omit-attributes',
     'const uint64_t attributes_length = compact_archive(spool, 8 + geometry_length, *attributes);',
     'const uint64_t attributes_length = attributes ? 1 : 0;',
     'test_compact_witness_matches_legacy_and_detects_each_change'),
    ('compact-spool-not-reset',
     'else spool_owner->reset();',
     'else {}',
     'test_compact_witness_matches_legacy_and_detects_each_change'),
    ('compact-memory-hash-short',
     'provider.bytes(window.data(), size, result.data()',
     'provider.bytes(window.data(), size ? size - 1 : 0, result.data()',
     'test_compact_witness_matches_legacy_and_detects_each_change'),
    ('object-count-lights',
     'return PyLong_FromUnsignedLong(bound->m_model->ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry));',
     'return PyLong_FromUnsignedLong(bound->m_model->ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry)'
     ' + bound->m_model->ActiveComponentCount(ON_ModelComponent::Type::RenderLight));',
     'test_render_light_is_not_an_object_row'),
    ('name-limit', '\n            if (name_length > max_name)', 'if (false)',
     'test_oversized_name_refuses'),
)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def execute(command, *, timeout, log):
    # Each compiler process is bounded; no shared production source is mutated.
    with log.open('w') as output:
        result = subprocess.run(command, cwd=ROOT, stdout=output, stderr=subprocess.STDOUT,
                                timeout=timeout, check=False)
    return result.returncode


def platform_tag():
    system = 'windows' if sys.platform == 'win32' else sys.platform
    machine = platform.machine().lower()
    return f"{system}-{'x86_64' if machine == 'amd64' else machine}"


def _memory_prefix(memory_max):
    """The Linux memory bound (`spike/memory_bound.py`): a systemd user scope, else RLIMIT_AS.
    Imported here so the Windows route needs nothing from `spike/`."""
    sys.path.insert(0, str(ROOT / 'spike'))
    import memory_bound

    return memory_bound.prefix(memory_max)


def bounded(seconds, command):
    """Linux: memory-capped systemd scope plus timeout. Windows: execute()'s subprocess timeout bounds it."""
    if WINDOWS:
        return list(command)
    return [*_memory_prefix('1024M'),
            'timeout', '--kill-after=5s', f'{seconds}s', *command]


def linux_compile_command(candidate_source, library, *, python_include, source_tree, archives):
    return [
        # Shared heavy-build lock: one bounded compiler may overlap other shared builders.
        'flock', '-s', '-w', '120', os.path.join(os.environ.get('NARWHAL_LOCK_DIR') or '/tmp', 'narwhal3d-heavy-build.lock'), *_memory_prefix('1024M'), 'timeout', '--kill-after=5s', '120s',
        'g++', '-std=c++17', '-O2', '-fPIC', '-shared', '-fvisibility=hidden',
        '-Wl,--exclude-libs,ALL', '-I' + str(python_include.resolve()),
        '-I' + str((source_tree / 'src/bindings').resolve()),
        '-I' + str((source_tree / 'src/lib/pybind11/include').resolve()),
        str(candidate_source.resolve()), '-Wl,--start-group',
        *(str(path.resolve()) for path in archives), '-Wl,--end-group', '-lpthread',
        '-o', str(library.resolve())]


def windows_compile_command(candidate_source, library, *, vcvars, python_include, source_tree,
                            opennurbs_lib_dir, python_lib):
    """One cmd.exe line: vcvars64 environment, then an MSVC /MD build of one variant.

    A string, not an argv list: cmd.exe must see the && operator, which list quoting would escape.
    Paths are used as given; the caller resolves them.
    """
    flags = ['/nologo', '/LD', '/MD', '/O2', '/EHsc', '/std:c++17', '/bigobj', '/DNOMINMAX', '/DUNICODE', '/D_UNICODE']
    includes = [python_include, source_tree / 'src/bindings', source_tree / 'src/lib/pybind11/include',
                source_tree / 'src/lib/opennurbs']
    libraries = [opennurbs_lib_dir / 'opennurbsStatic.lib', opennurbs_lib_dir / 'zlib.lib', python_lib]
    system_libraries = ['shlwapi.lib', 'usp10.lib', 'shell32.lib', 'ole32.lib', 'rpcrt4.lib',
                        'advapi32.lib', 'user32.lib', 'gdi32.lib']
    command = ['cmd /d /c call', f'"{vcvars}"', '&&', 'cl', *flags,
               *(f'"/I{path}"' for path in includes),
               f'"{candidate_source}"', f'"/Fo{library.with_suffix(".obj")}"',
               '/link', f'"/OUT:{library}"', *(f'"{path}"' for path in libraries), *system_libraries]
    return ' '.join(command)


def link_inputs(args):
    """Return (archives, needed): the link inputs recorded as pic_inputs, and every file needed before compiling."""
    if WINDOWS:
        archives = [args.opennurbs_lib_dir / 'opennurbsStatic.lib', args.opennurbs_lib_dir / 'zlib.lib',
                    args.python_lib]
    else:
        archives = [args.pic_build / item for item in (
            'libopennurbsStatic.a', 'android_uuid/libandroid_uuid.a',
            'freetype263/libopennurbs_public_freetype.a', 'zlib/libzlib.a')]
    needed = archives + [args.python_include / 'Python.h', args.source_tree / 'src/bindings/bindings.h']
    if WINDOWS:
        needed.append(args.vcvars)
    return archives, needed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source-tree', required=True, type=Path)
    parser.add_argument('--sdist', required=True, type=Path)
    parser.add_argument('--pic-build', type=Path, help='Linux: PIC openNURBS build directory')
    parser.add_argument('--vcvars', type=Path, help='Windows: vcvars64.bat')
    parser.add_argument('--opennurbs-lib-dir', type=Path,
                        help='Windows: directory with opennurbsStatic.lib and zlib.lib built /MD')
    parser.add_argument('--python-lib', type=Path, help='Windows: python313.lib')
    parser.add_argument('--python', required=True, type=Path)
    parser.add_argument('--rust-check', required=True, type=Path)
    parser.add_argument('--python-include', required=True, type=Path)
    parser.add_argument('--output-root', required=True, type=Path)
    parser.add_argument('--mutations', action='store_true')
    parser.add_argument('--core', required=True, type=Path)
    parser.add_argument('--stage-dev', action='store_true')
    parser.add_argument('--compact-bounds-checker', type=Path, help='Rust model_bounds actual size assertions')
    parser.add_argument('--compact-checker', type=Path, help='Rust compact-observer-check final-byte oracle')
    parser.add_argument('--compact-fixture', type=Path,
                        help='Linux compact proof: native model_fixture.cpp real >128MiB document (check_document_observer builds it)')
    args = parser.parse_args()
    if WINDOWS:
        if args.pic_build is not None or any(item is None for item in (
                args.vcvars, args.opennurbs_lib_dir, args.python_lib)):
            parser.error('Windows qualification requires --vcvars, --opennurbs-lib-dir and --python-lib, not --pic-build')
    elif args.pic_build is None:
        parser.error('Linux qualification requires --pic-build')
    if digest(args.sdist) != SDIST_SHA256:
        raise RuntimeError('rhino3dm source distribution hash mismatch')
    # Compare all upstream files we compile/include, not just the version string.
    inputs = {}
    with tarfile.open(args.sdist) as archive:
        for member in archive.getmembers():
            if not member.isfile():
                continue
            relative = Path(member.name).relative_to('rhino3dm-8.35.0')
            if not any(relative.is_relative_to(prefix) for prefix in (
                    'src/bindings', 'src/lib/opennurbs', 'src/lib/pybind11')):
                continue
            path = args.source_tree / relative
            expected = hashlib.sha256(archive.extractfile(member).read()).hexdigest()
            if not path.is_file() or digest(path) != expected:
                raise RuntimeError(f'upstream source mismatch: {relative}')
            inputs[str(relative)] = expected
    if not inputs:
        raise RuntimeError('empty upstream source inventory')
    args.output_root.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix='qualify-', dir=args.output_root))
    host_probe = subprocess.run(
        [str(args.python.resolve()), '-B', '-c',
         'import json,sys,sysconfig,rhino3dm,rhino3dm._rhino3dm as n; '
         'print(json.dumps(dict(version=rhino3dm.__version__,extension=n.__file__, '
         'cache_tag=sys.implementation.cache_tag,soabi=sysconfig.get_config_var("SOABI"))))'],
        capture_output=True, text=True, check=True, timeout=15)
    host = json.loads(host_probe.stdout)
    if host['version'] != '8.35.0':
        raise RuntimeError('candidate requires rhino3dm 8.35.0')
    host['sha256'] = digest(Path(host['extension']))
    frozen_paths = [SOURCE, TEST, args.core, Path(__file__),
                    ROOT / 'scripts/stage_document_observer.py',
                    ROOT / 'spike/test_document_observer_package.py',
                    ROOT / 'narwhal3d/native_object_registry.py',
                    ROOT / 'narwhal3d/native_document_observer.py',
                    ROOT / 'spike/test_document_registry_observed_abi.py',
                    ROOT / 'spike/test_document_registry_observer_loader.py']
    if args.compact_fixture is not None:
        if WINDOWS:
            raise RuntimeError('compact observer is Linux-only; Windows remains unqualified')
        if args.compact_checker is None or args.compact_bounds_checker is None:
            raise RuntimeError('--compact-fixture requires --compact-checker and --compact-bounds-checker')
        frozen_paths += [ROOT / 'narwhal3d/document_object_registry.py',
                         ROOT / 'narwhal3d/model.py', ROOT / 'narwhal3d/native_document_session.py',
                         ROOT / 'spike/test_document_registry_compact.py',
                         ROOT / 'native/document_observer/tests/model_fixture.cpp',
                         ROOT / 'native/application_core/Cargo.toml',
                         ROOT / 'native/command_core/Cargo.toml', ROOT / 'native/pure_core/Cargo.toml',
                         ROOT / 'native/application_core/Cargo.lock',
                         ROOT / 'native/application_core/include/narwhal_application_core.h',
                         args.compact_fixture]
        for crate in ('application_core', 'command_core', 'pure_core'):
            frozen_paths += sorted((ROOT / 'native' / crate / 'src').rglob('*.rs'))
        frozen_paths += [args.compact_checker, args.compact_bounds_checker, SOURCE.with_name('test_compact_fixture.h'),
                         SOURCE.with_name('test_compact_host.py'),
                         SOURCE.parent / 'tests/Cargo.toml', SOURCE.parent / 'tests/Cargo.lock',
                         SOURCE.parent / 'tests/src/main.rs', SOURCE.parent / 'tests/src/bin/model_bounds.rs',
                         SOURCE.parent / 'tests/src/bin/qualify.rs']
    frozen = {str(p): digest(p) for p in frozen_paths}
    source = SOURCE.read_text()
    archives, needed = link_inputs(args)
    for item in needed:
        if not item.is_file():
            raise RuntimeError(f'missing build input: {item}')
    entries = []
    variants = [('control', source, None)]
    if args.mutations:
        for label, old, new, case in MUTATIONS:
            if source.count(old) != 1:
                raise RuntimeError(f'nonunique mutation anchor: {label}')
            variants.append((label, source.replace(old, new), case))
        variants.append(('restored', source, None))
    if not WINDOWS and Path('/proc/meminfo').exists():
        available = int(next(line.split()[1] for line in Path('/proc/meminfo').read_text().splitlines()
                             if line.startswith('MemAvailable:')))
        if available < 5 * 1024**2:
            raise RuntimeError('need 4 GiB desktop reserve plus compiler allowance')
    for label, text, case in variants:
        directory = work / label
        directory.mkdir()
        candidate_source = directory / 'observer.cpp'
        candidate_source.write_text(text)
        library = directory / (WINDOWS_LIBRARY if WINDOWS else LINUX_LIBRARY)
        if WINDOWS:
            compile_command = windows_compile_command(
                candidate_source.resolve(), library.resolve(), vcvars=args.vcvars.resolve(),
                python_include=args.python_include.resolve(), source_tree=args.source_tree.resolve(),
                opennurbs_lib_dir=args.opennurbs_lib_dir.resolve(), python_lib=args.python_lib.resolve())
        else:
            compile_command = linux_compile_command(
                candidate_source, library, python_include=args.python_include,
                source_tree=args.source_tree, archives=archives)
        if execute(compile_command, timeout=260, log=directory / 'build.log'):
            raise RuntimeError(f'build failed, not a mutation kill: {directory}')
        test_command = bounded(30, [str(args.python.resolve()), '-B', str(TEST), '--library', str(library.resolve()),
                                    '--rust-check', str(args.rust_check.resolve()),
                                    '--core', str(args.core.resolve())])
        if case:
            test_command += ['--case', case]
        code = execute(test_command, timeout=40, log=directory / 'test.log')
        log = (directory / 'test.log').read_text()
        if case:
            if code != 1 or 'FAIL:' not in log or 'ERROR:' in log or 'AssertionError' not in log:
                raise RuntimeError(f'expected assertion RED, not crash/infrastructure error: {directory}')
            status = 'assertion RED'
        else:
            if code != 0 or '\nOK\n' not in log:
                raise RuntimeError(f'control failed: {directory}')
            status = 'GREEN'
        entries.append(dict(label=label, status=status, library=str(library), sha256=digest(library)))
        print(label, status, flush=True)
    if SOURCE.read_text() != source:
        raise RuntimeError('production observer source changed during qualification')
    receipt = dict(scope='observer component qualification; not live model/registry integration',
                   upstream_sdist_sha256=SDIST_SHA256, upstream_inputs=inputs, host=host,
                   source_sha256=digest(SOURCE), test_sha256=digest(TEST), entries=entries,
                   pic_inputs={str(p): digest(p) for p in archives},
                   source_tree=str(args.source_tree), rust_check_sha256=digest(args.rust_check), pid=os.getpid())
    path = work / 'receipt.json'
    path.write_text(json.dumps(receipt, indent=2) + '\n')
    library = Path(entries[-1]['library'])
    checks = (
        ('loader', ROOT / 'spike/test_document_registry_observer_loader.py',
         ['--library', str(library), '--receipt', str(path), '--mutations']),
        ('registry', ROOT / 'spike/test_document_registry_observed_abi.py',
         ['--core', str(args.core.resolve()), '--observer', str(library), '--receipt', str(path), '--mutations']),
    )
    receipt['integration'] = {}
    for label, test, options in checks:
        command = bounded(45, [str(args.python.resolve()), '-B', str(test), *options])
        if execute(command, timeout=55, log=work / f'{label}.log'):
            raise RuntimeError(f'{label} qualification failed: {work}')
        receipt['integration'][label] = dict(status='GREEN', test_sha256=digest(test))
    if args.compact_fixture is not None:
        test = ROOT / 'spike/test_document_registry_compact.py'
        command = [*_memory_prefix('8192M'), 'timeout', '--kill-after=5s', '180s',
                   str(args.python.resolve()), '-B', str(test), '--library', str(library),
                   '--core', str(args.core.resolve()), '--fixture', str(args.compact_fixture.resolve()),
                   '--bounds-checker', str(args.compact_bounds_checker.resolve())]
        if execute(command, timeout=190, log=work / 'compact-model.log'):
            raise RuntimeError(f'compact actual model qualification failed: {work}')
        producer_test = SOURCE.with_name('test_compact_host.py')
        parity = [*_memory_prefix('8192M'), 'timeout', '--kill-after=5s', '60s',
                  str(args.python.resolve()), '-B', str(producer_test), '--library', str(library),
                  '--core', str(args.core.resolve()), '--checker', str(args.compact_checker.resolve()),
                  '--case', 'test_actual_host_parity_and_unchanged']
        if execute(parity, timeout=70, log=work / 'compact-producer-parity.log'):
            raise RuntimeError(f'compact producer parity qualification failed: {work}')
        receipt['integration']['compact'] = dict(status='GREEN', test_sha256=digest(test),
                                                resource_contract='explicit-opt-in-cooperative-sdk-v1')
        sources = [str(p.relative_to(ROOT)) for p in frozen_paths
                   if p.is_relative_to(ROOT) and (any(p.is_relative_to(ROOT / 'native' / crate / 'src')
                       for crate in ('application_core', 'command_core', 'pure_core')) or p in (
                       SOURCE, ROOT / 'narwhal3d/document_object_registry.py',
                       ROOT / 'narwhal3d/model.py', ROOT / 'narwhal3d/native_document_session.py',
                       ROOT / 'narwhal3d/native_object_registry.py',
                       ROOT / 'narwhal3d/native_document_observer.py',
                       ROOT / 'native/application_core/Cargo.toml',
                       ROOT / 'native/command_core/Cargo.toml', ROOT / 'native/pure_core/Cargo.toml',
                       ROOT / 'native/application_core/Cargo.lock',
                       ROOT / 'native/application_core/include/narwhal_application_core.h'))]
        receipt['compact'] = dict(version=1, resource_contract='explicit-opt-in-cooperative-sdk-v1',
                                  observer_sha256=digest(library), core_sha256=digest(args.core),
                                  sources={name: digest(ROOT / name) for name in sources})
    if any(digest(p) != frozen[str(p)] for p in frozen_paths):
        raise RuntimeError('qualified input changed during observer integration checks')
    receipt['qualified_inputs'] = frozen
    receipt['integration']['core_sha256'] = digest(args.core)
    receipt['integration']['adapter_sha256'] = digest(ROOT / 'narwhal3d/native_object_registry.py')
    receipt['integration']['loader_sha256'] = digest(ROOT / 'narwhal3d/native_document_observer.py')
    path.write_text(json.dumps(receipt, indent=2) + '\n')
    if args.stage_dev:
        tag = platform_tag()
        if tag not in ('linux-x86_64', 'windows-x86_64'):
            raise RuntimeError('only Linux x86_64 and Windows x86_64 pairs have runtime qualification')
        if digest(SOURCE) != receipt['source_sha256'] or digest(TEST) != receipt['test_sha256']:
            raise RuntimeError('observer inputs changed before staging')
        destination = ROOT / 'artifacts/document-observer' / tag
        destination.parent.mkdir(parents=True, exist_ok=True)
        staging = Path(tempfile.mkdtemp(prefix='.stage-', dir=destination.parent))
        shutil.copy2(library, staging / library.name)
        shutil.copy2(path, staging / 'build.json')
        if digest(staging / library.name) != entries[-1]['sha256']:
            raise RuntimeError('staged observer hash mismatch')
        backup = None
        if destination.exists():
            backup = Path(tempfile.mkdtemp(prefix='preserved-', dir=destination.parent))
            backup.rmdir()
            destination.rename(backup)
        try:
            staging.rename(destination)
        except BaseException:
            if backup is not None and not destination.exists():
                backup.rename(destination)
            raise
        print('STAGED_OBSERVER', destination)
    print('OBSERVER_RECEIPT', path)


if __name__ == '__main__':
    main()
