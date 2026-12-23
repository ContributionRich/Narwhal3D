"""Host-facade smoke tests for Rust-owned load/save jobs; protocol lives in Rust."""
import ctypes as c
import json
from pathlib import Path
import subprocess
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from narwhal3d.native_document import DocumentCoreError, LoadJobs, SaveJobs

GUARD = dict(model=1, context=2, serial=3, state=4, generation=None, path=None)


class NativeJobsHostSmokeTests(unittest.TestCase):
    def setUp(self):
        self.queue = LoadJobs()
        self.addCleanup(lambda: self.queue.request('close'))

    def test_load_and_save_jobs_facade_round_trip(self):
        job = self.queue.request('request', guard=GUARD, strict=True)['job']
        self.assertEqual(self.queue.request('tick', guard=GUARD, paused=False)['action'], 'start')
        self.queue.request('complete', job=job, success=False)
        self.assertEqual(self.queue.request('tick', guard=GUARD, paused=False)['action'], 'error')
        saves = SaveJobs()
        try:
            first = saves.request('enqueue', autosave=False)
            self.assertEqual(first['action'], 'start')
            saves.request('finish', job=first['job'], failed=True)
            self.assertEqual(saves.request('info')['action'], 'idle')
        finally:
            saves.request('close')

    def test_malformed_native_values_are_not_accepted_or_replayed(self):
        reply = dict(status='ok', action='idle', queue=self.queue.queue, job=None, replaced=None)
        for changes in ({'job': True}, {'queue': 0}, {'action': 'invented'}):
            data = json.dumps(dict(reply, **changes)).encode()
            calls = []

            def bad_call(source, length, output, capacity):
                calls.append(1)
                c.memmove(output, data, len(data))
                return len(data)

            with patch.object(self.queue, 'call', side_effect=bad_call):
                with self.assertRaises(DocumentCoreError):
                    self.queue.request('info')
            self.assertEqual(calls, [1])

    def test_package_import_keeps_worker_free_of_blender_ui(self):
        code = (
            "import sys;sys.path.insert(0," + repr(str(ROOT)) + ");"
            "import narwhal3d;assert 'narwhal3d.ui' not in sys.modules;"
            "assert 'bpy' not in sys.modules"
        )
        subprocess.run([sys.executable, '-P', '-c', code], check=True, timeout=15)

    def test_missing_exports_fail_explicitly(self):
        with patch('narwhal3d.native_document_session.load_library', return_value=SimpleNamespace()):
            with self.assertRaisesRegex(DocumentCoreError, 'matching application-core'):
                LoadJobs()


if __name__ == '__main__':
    unittest.main()
