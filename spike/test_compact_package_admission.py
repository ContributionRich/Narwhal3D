#!/usr/bin/env python3
"""Compact NWWIT01 admission without sources (release package) and with stray sources.

Actual-host glue test: the loader's ctypes/PyCapsule admission must run in CPython with
the real observer extension and application core, so it cannot move to a Rust test.
The proof format itself is verified in Rust (source_tools verify_compact_package).
Run: --library OBSERVER.so --core libnarwhal_application_core.so [--mutations]
"""
from __future__ import annotations

import argparse
import ctypes
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
LOADER = 'narwhal3d/native_document_observer.py'
parser = argparse.ArgumentParser()
parser.add_argument('--library', type=Path, required=True)
parser.add_argument('--core', type=Path, required=True)
parser.add_argument('--mutation')
parser.add_argument('--case')
parser.add_argument('--mutations', action='store_true')
args = parser.parse_args()
os.environ['NARWHAL_COMPACT_OBSERVER'] = '1'
os.environ.pop('NARWHAL_DOCUMENT_MIRROR', None)
# (old, new, case) — each disables one admission check; the case must go RED.
MUTANTS = {
    'mode-always-source': ("packaged = not (root / 'native').exists()", 'packaged = False',
                           'test_package_admitted_without_sources'),
    'package-proof-ignored': ("_packaged_proof(root, proof, self._evidence.get('compact_package'), self._digest, core)",
                              'True', 'test_missing_proof_refused'),
    'skip-package-core': ("and package['core_sha256'] == core\n", '\n', 'test_proof_from_another_build_refused'),
    'skip-sources-digest': ("and package['sources_sha256'] == _sources_digest(sources)\n", '\n',
                            'test_proof_from_another_build_refused'),
    'skip-shipped-glue': ("and all(_sha(root / path) == value for path, value in sources.items()\n"
                          "                    if path.startswith('narwhal3d/')))",
                          ')', 'test_binary_or_glue_byte_change_refused'),
    'skip-fixed-inputs': ('and set(_COMPACT_FIXED) <= set(sources)\n', '\n', 'test_proof_from_another_build_refused'),
    'glob-closure': ('        paths.extend(sorted(str(path.relative_to(root)) for path in seen))',
                     "        paths.extend(sorted(str(p.relative_to(root)) for p in (root / 'native' / crate / 'src').rglob('*.rs')))",
                     'test_source_checkout_ignores_stray_but_refuses_compiled_edit'),
}


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def load(path, name):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


PRISTINE = load(ROOT / LOADER, '_pristine_loader')
SOURCES = PRISTINE.compact_sources(ROOT)
GLUE = [path for path in SOURCES if path.startswith('narwhal3d/')]
_shared = None  # the one observer extension this process may load
_packages = []  # TemporaryDirectory objects, removed at interpreter exit


class Admission(unittest.TestCase):
    def build(self, packaged):
        temp = tempfile.TemporaryDirectory(prefix='nw-compact-package-', dir='/var/tmp')
        # The one shared observer extension stays loaded from the first package, and
        # its C ABI library is re-read beside it, so packages live until process exit.
        _packages.append(temp)
        root = Path(temp.name)
        for path in (GLUE if packaged else SOURCES):
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / path, root / path)
        native = root / 'narwhal3d/native'
        (native / 'document-observer').mkdir(parents=True)
        library = native / 'document-observer/_narwhal_document_observer.so'
        shutil.copyfile(args.library, library)
        # The observer extension reads documents through the plain C ABI library beside it.
        native_abi = library.with_name('libnarwhal_document_observer.so')
        shutil.copyfile(Path(args.library).with_name(native_abi.name), native_abi)
        self.core = native / 'libnarwhal_application_core.so'
        shutil.copyfile(args.core, self.core)
        digest = sha(library)
        proof = dict(version=1, resource_contract='explicit-opt-in-cooperative-sdk-v1',
                     observer_sha256=digest, native_abi_sha256=sha(native_abi), core_sha256=sha(self.core),
                     sources={path: sha(ROOT / path) for path in SOURCES})
        tag = PRISTINE._platform_tag()
        self.record = dict(upstream_sdist_sha256=PRISTINE._SDIST,
            host=dict(version=PRISTINE.r3.__version__, cache_tag=sys.implementation.cache_tag,
                      soabi=PRISTINE.sysconfig.get_config_var('SOABI'),
                      sha256=PRISTINE._selected_hosts(tag)[tag]),
            entries=[dict(label='control', status='GREEN', sha256=digest,
                          native_abi_sha256=sha(native_abi))], compact=proof)
        if packaged:
            self.record['compact_package'] = dict(version=1, observer_sha256=digest,
                core_sha256=proof['core_sha256'], sources_sha256=PRISTINE._sources_digest(proof['sources']))
        self.root, self.library, self.receipt = root, library, library.with_name('build.json')
        self.save()
        self.api = load(root / LOADER, '_fixture_loader')
        if args.mutation:
            old, new, _ = MUTANTS[args.mutation]
            source = (root / LOADER).read_text()
            assert source.count(old) == 1, args.mutation
            exec(compile(source.replace(old, new), str(root / LOADER), 'exec'), self.api.__dict__)
        self.assertEqual(self.api.Path(self.api.__file__).resolve().parents[1], root.resolve())

    def save(self):
        self.receipt.write_text(json.dumps(self.record))

    def bind(self, core=None):
        global _shared
        self.api._loaded = _shared
        observer = self.api.load_candidate(self.library, self.receipt)
        _shared = self.api._loaded
        observer.bind_core(ctypes.CDLL(str(core or self.core)))
        return observer

    def admitted(self):
        try:
            return self.bind()
        except self.api.ObservationUnavailable as error:
            self.fail(f'valid pair refused: {error}')

    def refused(self, kind='package', core=None):
        with self.assertRaisesRegex(self.api.ObservationUnavailable, f'{kind}-qualified compact'):
            self.bind(core)

    def test_package_admitted_without_sources(self):
        self.build(packaged=True)
        self.assertFalse((self.root / 'native').exists())
        observer = self.admitted()
        self.assertTrue(observer.compact_status()['available'])
        self.assertEqual(observer.observe(PRISTINE.r3.File3dm())[:8], b'NWWIT01\0')

    def test_binary_or_glue_byte_change_refused(self):
        self.build(packaged=True)
        changed = self.root / 'other-core.so'
        changed.write_bytes(self.core.read_bytes() + b'\0')  # one byte; still loadable
        self.refused(core=changed)
        glue = self.root / 'narwhal3d/model.py'
        glue.write_text(glue.read_text() + '\n')
        self.refused()

    def test_missing_proof_refused(self):
        self.build(packaged=True)
        del self.record['compact_package']
        self.save()
        self.refused()

    def test_proof_from_another_build_refused(self):
        self.build(packaged=True)
        package = dict(self.record['compact_package'])
        for key, value in (('core_sha256', '1' * 64), ('sources_sha256', '2' * 64)):
            self.record['compact_package'] = dict(package, **{key: value})
            self.save()
            self.refused()
        # Another build's consistent proof that omits a fixed source input.
        self.record['compact_package'] = package
        sources = self.record['compact']['sources']
        del sources['native/application_core/Cargo.lock']
        package['sources_sha256'] = PRISTINE._sources_digest(sources)
        self.save()
        self.refused()

    def test_source_checkout_ignores_stray_but_refuses_compiled_edit(self):
        self.build(packaged=False)
        stray = self.root / 'native/pure_core/src/stray_untracked.rs'
        stray.write_text('fn stray() {}\n')
        self.assertTrue(self.admitted().compact_status()['available'])
        compiled = self.root / 'native/pure_core/src/lib.rs'
        compiled.write_text(compiled.read_text() + '\n// edited\n')
        self.refused('source')


def mutations():
    for name, (_, _, case) in MUTANTS.items():
        result = subprocess.run([sys.executable, '-B', __file__, '--library', str(args.library),
                                 '--core', str(args.core), '--mutation', name, '--case', case],
                                capture_output=True, text=True, timeout=120)
        if result.returncode == 0 or 'FAIL:' not in result.stderr or 'ERROR:' in result.stderr:
            print(result.stderr[-3000:])
            raise SystemExit(f'mutant {name} was not an assertion RED')
        print(f'RED assertion: {name} ({case})')


if __name__ == '__main__':
    suite = (unittest.defaultTestLoader.loadTestsFromName(args.case, Admission) if args.case
             else unittest.defaultTestLoader.loadTestsFromTestCase(Admission))
    ok = unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful()
    if ok and args.mutations:
        mutations()
    sys.exit(not ok)
