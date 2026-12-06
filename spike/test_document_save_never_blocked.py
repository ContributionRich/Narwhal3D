"""Save is never blocked by one object, and never silently loses work.

Layers under test (narwhal3d.narwhal_document.save_model):
  * a declaration problem (tagged exact, master missing) is repaired from the recipe;
  * an object whose exact solid the validator refuses for a reason no repair addresses is
    kept as display geometry, honestly marked NOT exact, while every other object saves
    exactly and the reason is reported;
  * a validator that runs out of time/memory is retried with larger limits;
  * if the archive still cannot be produced, an interchange copy is written beside it.

Run in Blender: blender -b --factory-startup --python-exit-code 1 --python <this> [-- --mutations]
"""
import math
import inspect
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
import rhino3dm as r3
from narwhal3d import bridge, kernel, narwhal_document as doc
from narwhal3d.kernel import occt_backend as ob
from narwhal3d.model import NarwhalModel


def solid(recipe_source):
    recipe = kernel.recipe_of(recipe_source)
    master = ob.from_recipe(recipe)
    proxy = bridge._proxy_from_occt(master)
    kernel.register_master(proxy, master)
    kernel.record_recipe(proxy, recipe)
    return proxy


def two_solids():
    model = NarwhalModel()
    a, _ = model.add_object(solid(bridge.make_cylinder((0, 0, 0), 1, 3)), 'Keep', 0)
    b, _ = model.add_object(solid(bridge.make_cylinder((5, 0, 0), 1, 2)), 'Broken', 0)
    return model, a, b


def bow_tie_face():
    """SYNTHETIC: one planar face trimmed by a self-crossing loop. openNURBS calls the brep
    valid; OCCT's BRepCheck rejects the face it converts to (the shape class a real file's
    2-face planar shell fell into)."""
    corners = [(0, 0, 0), (4, 4, 0), (4, 0, 0), (0, 4, 0), (0, 0, 0)]
    loop = r3.PolylineCurve([r3.Point3d(*p) for p in corners])
    return r3.Brep.CreateTrimmedPlane(r3.Plane.WorldXY(), loop)


def within_tolerance_solid(tolerance=0.01):
    """SYNTHETIC: a box cut by a wavy bicubic surface whose interior poles are then moved
    by 0.008 -- less than the 0.01 file tolerance it is sewn at -- so the cut edges sit
    within tolerance of, not on, the curved face. Returned as an un-adopted exact document
    brep (the openNURBS writer builds it from the OCCT faces), like a real file's
    polysurface. OCCT's volume integrator then disagrees between this shape's analytic
    planes and its exact NURBS form by more than the proxy-volume allowance."""
    from OCP.BRepAlgoAPI import BRepAlgoAPI_Cut
    from OCP.BRepBuilderAPI import BRepBuilderAPI_MakeFace
    from OCP.BRepPrimAPI import BRepPrimAPI_MakeBox, BRepPrimAPI_MakeHalfSpace
    from OCP.GeomAPI import GeomAPI_PointsToBSplineSurface
    from OCP.TopAbs import TopAbs_SOLID
    from OCP.TopExp import TopExp_Explorer
    from OCP.TopoDS import TopoDS
    from OCP.collections import Array2_gp_Pnt
    from OCP.gp import gp_Pnt
    size, rows, cols = 10.0, 11, 10
    grid = Array2_gp_Pnt(1, rows, 1, cols)
    for i in range(rows):
        for j in range(cols):
            x, y = -1.2 * size + 2.4 * size * i / (rows - 1), -1.2 * size + 2.4 * size * j / (cols - 1)
            grid.SetValue(i + 1, j + 1, gp_Pnt(
                x, y, 0.7 * size + 0.3 * size * math.sin(1.3 * x / size + 0.4) * math.cos(0.9 * y / size)))
    face = BRepBuilderAPI_MakeFace(GeomAPI_PointsToBSplineSurface(grid).Surface(), 1e-7).Face()
    half = BRepPrimAPI_MakeHalfSpace(face, gp_Pnt(0, 0, 3 * size)).Solid()
    box = BRepPrimAPI_MakeBox(gp_Pnt(-size, -0.8 * size, 0), 2 * size, 1.6 * size, 1.4 * size).Shape()
    cut = TopExp_Explorer(BRepAlgoAPI_Cut(box, half).Shape(), TopAbs_SOLID)
    data = bridge.brep_data(bridge._proxy_from_occt(TopoDS.Solid(cut.Current())))
    for item in data['faces']:
        poles = item['surface']['poles']
        if item['surface']['degree_u'] > 1 and item['surface']['degree_v'] > 1:
            for i in range(1, len(poles) - 1):
                for j in range(1, len(poles[i]) - 1):
                    poles[i][j][2] += 0.008 * math.sin(i * 1.7 + j)
    shape = ob.shape_from_brep_data(data, sew_tolerance=tolerance)
    assert ob.is_airtight(shape), 'synthetic within-tolerance solid must be airtight'
    brep = bridge._proxy_from_occt(shape)
    assert brep.GetUserString(kernel.DOCUMENT_FORM_KEY) == 'exact', (
        'this check needs the openNURBS brep writer (NARWHAL3D_BREP_WRITER)')
    brep.SetUserString(kernel.DOCUMENT_FORM_KEY, '')  # a foreign polysurface has none
    return brep


class SaveNeverBlockedTests(unittest.TestCase):
    def test_invalid_master_is_named_and_only_that_object_is_set_aside(self):
        # MEASURED on a real file: an invalid adopted master made Save refuse the WHOLE
        # document ("unsupported or invalid exact OCCT shape") without naming it, so the
        # per-object repair could not run and only an emergency copy was written.
        model, a, _b = two_solids()
        brep = bow_tie_face()
        invalid = ob.shape_from_brep_data(bridge.brep_data(brep), sew_tolerance=1e-3)
        self.assertFalse(ob.is_valid(invalid))
        kernel.register_master(brep, invalid)  # bypasses adoption's gate on purpose
        bad, _ = model.add_object(brep, 'BowTie', 0)
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'invalid-master.narwhal'
            self.assertTrue(doc.save_model(model, target))
            self.assertFalse(list(Path(folder).glob('*emergency*')))
            note = ' '.join(model.last_save_warnings)
            self.assertIn('BowTie: saved as its exact NURBS polysurface', note)
            self.assertIn('invalid exact OCCT shape', note)
            kept = model.file.Objects.FindId(bad).Geometry
            self.assertIsNone(kernel.master_of(kept))
            self.assertEqual(kernel.representation_of(kept), kernel.ANALYTIC)
            reopened = doc.load_model(target)
            self.assertEqual(reopened.object_count(), 3)
            self.assertEqual(len(reopened._native_master_bindings), 2)  # both solids exact
            self.assertIsNotNone(reopened.file.Objects.FindId(a))

    def test_adoption_refuses_a_master_the_kernel_checker_rejects(self):
        brep = bow_tie_face()
        self.assertTrue(brep.IsValid)                  # openNURBS accepts it ...
        self.assertFalse(bridge.adopt_brep(brep, 1e-3))  # ... OCCT's checker does not
        self.assertIsNone(kernel.master_of(brep))
        self.assertIn('kernel checker rejects', bridge._LAST_ADOPT[0])
        self.assertIsNone(kernel.honesty_problem(brep))
        bridge.rehydrate_document([brep], 1e-3)
        adopted, declined = bridge.last_adoption()
        self.assertEqual(adopted, 0)
        self.assertTrue(any('kernel checker rejects' in why for why in declined), declined)
        self.assertIsNone(kernel.master_of(brep))

    def test_adopted_within_tolerance_solid_stays_exact_on_first_save(self):
        # MEASURED on real files: adopted masters were demoted on first save with "does
        # not match its exact proxy volume" although master and proxy cut each other to
        # 0.0 both ways -- the worker integrated the master's NURBS form against the
        # proxy's analytic form. Same allowance; like is compared with like.
        brep = within_tolerance_solid(0.01)
        self.assertTrue(bridge.adopt_brep(brep, 0.01), bridge._LAST_ADOPT[0])
        model = NarwhalModel()
        model.set_absolute_tolerance(0.01)
        object_id, _ = model.add_object(brep, 'Adopted', 0)
        live = kernel.master_of(model.file.Objects.FindId(object_id).Geometry)
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'adopted.narwhal'
            self.assertTrue(doc.save_model(model, target))
            self.assertEqual(model.last_save_warnings, [])
            stored = model.file.Objects.FindId(object_id).Geometry
            self.assertIs(kernel.master_of(stored), live)
            reopened = doc.load_model(target)
            doc.commit_masters(reopened)
            master = kernel.master_of(reopened.file.Objects.FindId(object_id).Geometry)
            self.assertIsNotNone(master)
            self.assertEqual(dict(ob.face_types(master)), dict(ob.face_types(live)))
            self.assertAlmostEqual(ob.volume(master), ob.volume(live), delta=1e-9 * ob.volume(live))

    def test_missing_master_is_reattached_from_recipe(self):
        model, a, _b = two_solids()
        item = model.file.Objects.FindId(a)
        orphan = item.Geometry.Duplicate()
        orphan.SetUserString(kernel.MASTER_KEY, 'm-does-not-exist')
        model.replace_geometry(a, orphan)
        self.assertIsNotNone(kernel.honesty_problem(model.file.Objects.FindId(a).Geometry))
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'reattach.narwhal'
            self.assertTrue(doc.save_model(model, target))
            self.assertTrue(any('re-attached' in n for n in model.last_save_warnings))
            reopened = doc.load_model(target)
            self.assertEqual(len(reopened._native_master_bindings), 2)

    def test_unrepairable_object_is_kept_honestly_and_the_rest_saves(self):
        model, a, b = two_solids()
        real = doc._validate_in_worker
        refused = {'n': 0}

        def validate(root, count, **kw):
            # The validator refuses object B's exact solid while it is still exact.
            if kernel.master_of(model.file.Objects.FindId(b).Geometry) is not None:
                refused['n'] += 1
                raise doc.NarwhalDocumentError(
                    f'exact-master validation worker failed: master {b} is invalid')
            return real(root, count, **kw)

        with tempfile.TemporaryDirectory() as folder, \
                patch.object(doc, '_validate_in_worker', side_effect=validate):
            target = Path(folder) / 'partial.narwhal'
            self.assertTrue(doc.save_model(model, target))
            self.assertGreaterEqual(refused['n'], 1)
            note = ' '.join(model.last_save_warnings)
            broken = model.file.Objects.FindId(b).Geometry
            self.assertIsNone(kernel.master_of(broken))
            # Honest either way: an exact NURBS document object stays ANALYTIC (and says
            # its kernel solid was set aside); a triangulated one becomes MESH_DERIVED.
            expected = {kernel.ANALYTIC: 'Broken: saved as its exact NURBS polysurface',
                        kernel.MESH_DERIVED: 'Broken: saved as display geometry only'}
            self.assertIn(kernel.representation_of(broken), expected)
            self.assertIn(expected[kernel.representation_of(broken)], note)
            self.assertIsNone(kernel.honesty_problem(broken))
            reopened = doc.load_model(target)
            self.assertEqual(reopened.object_count(), 2)
            self.assertEqual(len(reopened._native_master_bindings), 1)  # Keep stays exact

    def test_validator_crash_preserves_exact_masters_and_existing_destination(self):
        # MEASURED on a real file: the validator segfaulted inside an OCCT Boolean (12 GB
        # needed, 4 GiB allowed) and Save reported "exact-master validation worker
        # failed: " -- an empty reason -- and refused the whole document. Here the REAL
        # worker runs and is killed by SIGSEGV when it reaches object B.
        from narwhal3d import document_worker
        model, a, b = two_solids()
        original_command = doc._worker_command
        with tempfile.TemporaryDirectory() as folder:
            script = Path(folder) / 'crash-on-b.py'
            script.write_text(
                'import os, signal, sys\n'
                f'sys.path.insert(0, {str(ROOT)!r})\n'
                'from narwhal3d import document_worker\n'
                'from narwhal3d.kernel import occt_backend\n'
                'real = occt_backend.shape_from_bytes\n'
                'progress = os.path.join(sys.argv[sys.argv.index("--") + 1], '
                'document_worker.PROGRESS_FILE)\n'
                'def decode(*args, **kwargs):\n'
                '    if os.path.exists(progress) and open(progress).read() == '
                f'{str(b)!r}:\n'
                '        os.kill(os.getpid(), signal.SIGSEGV)\n'
                '    return real(*args, **kwargs)\n'
                'occt_backend.shape_from_bytes = decode\n'
                'document_worker.main()\n')

            def crashing(extracted):
                argv = list(original_command(extracted))
                argv[argv.index('--') - 1] = str(script)
                return tuple(argv)

            target = Path(folder) / 'crashed.narwhal'
            self.assertTrue(doc.save_model(model, target))
            original_bytes = target.read_bytes()
            original_masters = {key: kernel.master_of(model.file.Objects.FindId(key).Geometry)
                                for key in (a, b)}
            original_master_bytes = {key: bytes(ob.shape_to_bytes(master, triangles=False))
                                     for key, master in original_masters.items()}
            original_geometry = {key: bridge.brep_data(model.file.Objects.FindId(key).Geometry)
                                 for key in (a, b)}
            original_recipes = {key: kernel.recipe_of(model.file.Objects.FindId(key).Geometry)
                               for key in (a, b)}
            real_validate = doc._validate_in_worker
            limits = []

            def validate(root, count, **kwargs):
                limits.append((kwargs['timeout'], kwargs['memory_mib']))
                kwargs['reuse_proofs'] = False  # force this real worker through object B
                return real_validate(root, count, **kwargs)

            with patch.object(doc, '_worker_command', side_effect=crashing), \
                    patch.object(doc, '_validate_in_worker', side_effect=validate), \
                    patch.object(doc, '_demote', side_effect=AssertionError('crash must not demote')):
                with self.assertRaises(doc.NarwhalDocumentError) as caught:
                    doc.save_model(model, target)
            self.assertEqual(limits, [(600, 4096), (1800, 8192)])
            note = str(caught.exception)
            self.assertIn(str(b), note)
            self.assertIn('Exact masters are preserved', note)
            self.assertIn('retry Save', note)
            self.assertTrue('signal 11' in note or 'without a report' in note, note)
            self.assertEqual(target.read_bytes(), original_bytes)
            for key in (a, b):
                geometry = model.file.Objects.FindId(key).Geometry
                self.assertIs(kernel.master_of(geometry), original_masters[key])
                self.assertTrue(document_worker._same_native_value(
                    original_master_bytes[key],
                    bytes(ob.shape_to_bytes(kernel.master_of(geometry), triangles=False))))
                self.assertEqual(bridge.brep_data(geometry), original_geometry[key])
                self.assertEqual(kernel.recipe_of(geometry), original_recipes[key])
            reopened = doc.load_model(target)
            self.assertEqual(len(reopened._native_master_bindings), 2)
            # Once the validator is healthy the same model saves and reloads exactly.
            self.assertTrue(doc.save_model(model, target))
            reopened = doc.load_model(target)
            doc.commit_masters(reopened)
            for key in (a, b):
                geometry = reopened.file.Objects.FindId(key).Geometry
                self.assertIsNotNone(kernel.master_of(geometry))
                self.assertEqual(kernel.recipe_of(geometry), original_recipes[key])
                self.assertEqual(dict(ob.face_types(kernel.master_of(geometry))),
                                 dict(ob.face_types(original_masters[key])))


    def _reported_worker_failure(self, mode):
        # Actual bounded child + supervisor: a flushed refusal is NOT completion.
        from narwhal3d import converter_process
        import json
        model, a, b = two_solids()
        originals = {key: (kernel.master_of(model.file.Objects.FindId(key).Geometry),
                           kernel.recipe_of(model.file.Objects.FindId(key).Geometry),
                           bridge.brep_data(model.file.Objects.FindId(key).Geometry))
                     for key in (a, b)}
        real_run = converter_process.run
        results = []
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'preserved.narwhal'
            target.write_bytes(b'existing exact destination')
            script = Path(folder) / 'reported-worker.py'
            message = f'master {b} is invalid'
            payload = ('NARWHAL-DOCUMENT-WORKER ' +
                       json.dumps({'error': message, 'errors': [message]}))
            if mode == 'malformed':
                payload = 'NARWHAL-DOCUMENT-WORKER {"error": "master ' + str(b)
            ending = {'signal': 'os.kill(os.getpid(), signal.SIGSEGV)',
                      'timeout': 'time.sleep(60)',
                      'exit2': 'sys.exit(2)',
                      'malformed': 'sys.exit(0)',
                      'refusal': 'sys.exit(1)',
                      'transport': 'sys.exit(1)',
                      'transport_error': 'sys.exit(1)'}[mode]
            script.write_text('import os, signal, sys, time\n'
                              f'print({payload!r}, flush=True)\n' + ending + '\n')

            def command(root):
                argv = list(original_command(root))
                argv[argv.index('--') - 1] = str(script)
                return tuple(argv)

            def run(*args, **kwargs):
                if mode == 'timeout':
                    kwargs['timeout'] = 0.5
                result = real_run(*args, **kwargs)
                results.append(result)
                return result

            original_command = doc._worker_command
            # Transport corruption is injected at the native JSON boundary, after
            # the real producer/supervisor completed; no fake geometry validator.
            import subprocess
            real_subprocess_run = subprocess.run

            def corrupt(*args, **kwargs):
                completed = real_subprocess_run(*args, **kwargs)
                if mode == 'transport_error':
                    packet = json.loads(completed.stdout)
                    packet['error'] = 'supervisor transport failed after output'
                    completed.stdout = json.dumps(packet)
                else:
                    completed.stdout = '{malformed supervisor transport'
                return completed

            from contextlib import nullcontext
            transport = (patch.object(converter_process.subprocess, 'run', side_effect=corrupt)
                         if mode in ('transport', 'transport_error') else nullcontext())
            with patch.object(doc, '_worker_command', side_effect=command), \
                    patch.object(converter_process, 'run', side_effect=run), transport:
                if mode == 'refusal':
                    with self.assertRaises(doc.NarwhalDocumentError) as caught:
                        doc._validate_in_worker(Path(folder), 2, collect_errors=True)
                    self.assertEqual(caught.exception.errors, [message])
                    self.assertFalse(hasattr(caught.exception, 'in_progress'))
                    notes, attempts = [], {}
                    doc._recover_from_refusal(model, target, caught.exception, notes, attempts, {})
                    self.assertIsNone(kernel.master_of(model.file.Objects.FindId(b).Geometry))
                    self.assertEqual(attempts[str(b)], {'demote'})
                    self.assertTrue(notes)
                else:
                    with self.assertRaises(doc.NarwhalDocumentError):
                        doc.save_model(model, target)
            self.assertEqual(target.read_bytes(), b'existing exact destination')
            self.assertTrue(results)
            self.assertTrue(all(result.native for result in results), 'exercise staged supervisor')
            if mode != 'transport':
                self.assertTrue(all('NARWHAL-DOCUMENT-WORKER ' in result.stdout
                                    for result in results), 'producer flushed its report')
            if mode == 'signal':
                self.assertTrue(all(result.returncode == -11 for result in results))
            elif mode == 'timeout':
                self.assertTrue(all(result.timed_out for result in results))
            elif mode == 'transport':
                self.assertTrue(all('invalid JSON' in result.error for result in results))
            elif mode == 'transport_error':
                self.assertTrue(all(result.error and 'transport failed' in result.error
                                    and 'NARWHAL-DOCUMENT-WORKER ' in result.stdout
                                    for result in results))
            self.assertEqual(len(results), 2 if mode in ('signal', 'timeout') else 1)
            for key, (master, recipe, geometry) in originals.items():
                if mode == 'refusal' and key == b:
                    continue
                current = model.file.Objects.FindId(key).Geometry
                self.assertIs(kernel.master_of(current), master)
                self.assertEqual(kernel.recipe_of(current), recipe)
                self.assertEqual(bridge.brep_data(current), geometry)

    def test_report_then_signal_preserves_exact_save(self):
        self._reported_worker_failure('signal')

    def test_report_then_timeout_preserves_exact_save(self):
        self._reported_worker_failure('timeout')

    def test_report_then_abnormal_status_preserves_exact_save(self):
        self._reported_worker_failure('exit2')

    def test_malformed_worker_report_preserves_exact_save(self):
        self._reported_worker_failure('malformed')

    def test_malformed_supervisor_transport_preserves_exact_save(self):
        self._reported_worker_failure('transport')

    def test_report_with_transport_error_preserves_exact_save(self):
        self._reported_worker_failure('transport_error')

    def test_completed_structured_refusal_keeps_existing_policy(self):
        self._reported_worker_failure('refusal')

    def test_crash_stderr_cannot_masquerade_as_a_master_refusal(self):
        model, a, b = two_solids()
        original = kernel.master_of(model.file.Objects.FindId(b).Geometry)
        error = doc.NarwhalDocumentError(f'worker failed: signal 11 while checking master {b} ')
        error.in_progress = None  # crash may precede the first progress write
        notes, attempts = [], {}
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'preserved.narwhal'
            target.write_bytes(b'existing destination')
            limits = doc._recover_from_refusal(model, target, error, notes, attempts, {})
            self.assertEqual(limits, {'timeout': 1800, 'memory_mib': 8192})
            with self.assertRaises(doc.NarwhalDocumentError):
                doc._recover_from_refusal(model, target, error, notes, attempts, limits)
            self.assertEqual(target.read_bytes(), b'existing destination')
        self.assertEqual(attempts, {})
        self.assertIs(kernel.master_of(model.file.Objects.FindId(b).Geometry), original)
        self.assertIsNotNone(kernel.master_of(model.file.Objects.FindId(a).Geometry))

    def test_worker_failure_reason_is_never_empty(self):
        from narwhal3d import converter_process, document_worker
        self.assertEqual(doc.WORKER_PROGRESS_FILE, document_worker.PROGRESS_FILE)
        with tempfile.TemporaryDirectory() as folder:
            for result, expected in (
                    (converter_process.Result(1, '', '', False, None, True),
                     'exited with status 1 without a report'),
                    (converter_process.Result(1, '', '', True, None, True),
                     'timed out after 600 seconds')):
                with patch.object(doc.converter_process, 'run', return_value=result):
                    with self.assertRaises(doc.NarwhalDocumentError) as caught:
                        doc._validate_in_worker(Path(folder), 0)
                self.assertIn(expected, str(caught.exception))
                self.assertIsNone(caught.exception.in_progress)

    def test_resource_failure_retries_with_larger_limits(self):
        model, _a, _b = two_solids()
        real = doc._validate_in_worker
        seen = []

        def validate(root, count, **kw):
            seen.append((kw.get('timeout'), kw.get('memory_mib')))
            if len(seen) == 1:
                raise doc.NarwhalDocumentError('exact-master validation worker failed: timed out')
            return real(root, count, **kw)

        with tempfile.TemporaryDirectory() as folder, \
                patch.object(doc, '_validate_in_worker', side_effect=validate):
            self.assertTrue(doc.save_model(model, Path(folder) / 'retry.narwhal'))
        self.assertEqual(seen, [(600, 4096), (1800, 8192)])

    def test_unwritable_archive_leaves_an_emergency_copy(self):
        model, _a, _b = two_solids()
        with tempfile.TemporaryDirectory() as folder, \
                patch.object(doc, '_validate_in_worker', side_effect=doc.NarwhalDocumentError(
                    'exact-master validation worker failed: disk refused')):
            target = Path(folder) / 'lost.narwhal'
            with self.assertRaises(doc.NarwhalDocumentError) as caught:
                doc.save_model(model, target)
            emergency = Path(folder) / 'lost (emergency copy).3dm'
            self.assertTrue(emergency.exists() and emergency.stat().st_size > 0)
            self.assertIn(str(emergency), str(caught.exception))
            self.assertFalse(target.exists())


if __name__ == '__main__':
    args = sys.argv[sys.argv.index('--') + 1:] if '--' in sys.argv else []
    result = unittest.TextTestRunner(verbosity=2).run(
        unittest.defaultTestLoader.loadTestsFromTestCase(SaveNeverBlockedTests))
    failed = not result.wasSuccessful()
    if '--mutations' in args:
        for label, target, value in (('no demotion', '_demote', None),
                                     ('no emergency copy', '_emergency_copy', None)):
            replacement = (lambda *a, **k: (_ for _ in ()).throw(doc.NarwhalDocumentError('x'))) \
                if label == 'no demotion' else (lambda *a, **k: None)
            with patch.object(doc, target, side_effect=replacement):
                red = unittest.TextTestRunner(verbosity=0).run(unittest.TestSuite([
                    SaveNeverBlockedTests('test_unrepairable_object_is_kept_honestly_and_the_rest_saves'
                                          if label == 'no demotion' else
                                          'test_unwritable_archive_leaves_an_emergency_copy')]))
            print(('RED verified: ' if not red.wasSuccessful() else 'FAIL: mutation survived: ') + label)
            failed = failed or red.wasSuccessful()
    if '--mutations' in args:
        validator_source = inspect.getsource(doc._validate_in_worker)
        refusal_start = validator_source.index('    if reported_refusal:\n')
        refusal_end = validator_source.index('    if not isinstance(report, dict)', refusal_start)
        early_refusal = (validator_source[refusal_start:refusal_end]
                         + '    # The worker deliberately exits 1')
        for module, target, old, new, name, label in (
            (doc, '_validate_in_worker', '    # The worker deliberately exits 1',
             early_refusal,
             'test_report_then_signal_preserves_exact_save', 'report before signal completion'),
            (doc, '_validate_in_worker', '    # The worker deliberately exits 1',
             early_refusal,
             'test_report_then_timeout_preserves_exact_save', 'report before timeout completion'),
            (doc, '_validate_in_worker', '    # The worker deliberately exits 1',
             early_refusal,
             'test_report_with_transport_error_preserves_exact_save', 'report before transport_error completion'),
            (bridge, '_conversion_outcome', 'if not airtight and not occt.is_valid(shape):',
             'if False:', 'test_adoption_refuses_a_master_the_kernel_checker_rejects',
             'invalid open shell admitted'),
            (doc, '_shape_record', 'f"master {_object_uuid(file_object)} is an unsupported "',
             'f"an unsupported "', 'test_invalid_master_is_named_and_only_that_object_is_set_aside',
             'invalid master refusal has no UUID'),
            (doc, '_recover_from_refusal', '    if not refused:\n        emergency',
             '    if not refused and getattr(exc, "in_progress", None):\n'
             '        _demote(model, model.file.Objects.FindId(exc.in_progress), str(exc))\n'
             '    if not refused:\n        emergency',
             'test_validator_crash_preserves_exact_masters_and_existing_destination',
             'crash-driven master demotion'),
            (doc, '_recover_from_refusal', 'if hasattr(exc, "in_progress"):',
             'if False:', 'test_crash_stderr_cannot_masquerade_as_a_master_refusal',
             'crash stderr parsed as geometry refusal'),
            (doc, '_validate_in_worker', 'error.in_progress = _in_progress(root)',
             'error.in_progress = None',
             'test_validator_crash_preserves_exact_masters_and_existing_destination',
             'lost crashed-object UUID'),
            (doc, '_validate_in_worker', 'f"the validator process exited with status {result.returncode} "',
             'f""', 'test_worker_failure_reason_is_never_empty', 'empty worker failure reason')):
            original = getattr(module, target)
            source = inspect.getsource(original)
            assert old in source, label
            exec(compile(source.replace(old, new), '<save-mutant>', 'exec'), module.__dict__)
            try:
                red = unittest.TextTestRunner(verbosity=0).run(unittest.TestSuite([
                    SaveNeverBlockedTests(name)]))
                print(('RED verified: ' if not red.wasSuccessful() else 'FAIL: mutation survived: ') + label)
                failed = failed or red.wasSuccessful()
            finally:
                setattr(module, target, original)
        restored = unittest.TextTestRunner(verbosity=1).run(
            unittest.defaultTestLoader.loadTestsFromTestCase(SaveNeverBlockedTests))
        failed = failed or not restored.wasSuccessful()
    if failed:
        raise RuntimeError('save-never-blocked regression failed')
