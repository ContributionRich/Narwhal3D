"""M1 STEP oracle for a derived solid; never cap or modify the product sweep.

Run with bundled plain Python -B and the Freeform native library selected (see
../docs/surfacing/STEP_ROUNDTRIP.md). The independent geometry oracle runs natively on exact STEP-reader B-reps. Missing native support is an error.
--mutation {origin,scale,units,interior} deliberately exits RED without source edits.
"""
import argparse
import ctypes
import json
from pathlib import Path
import tempfile
import unittest

from test_surfacing_freeform import MATRIX, build, ob, witness
from test_surfacing_interior import change_only_interior
from narwhal3d import native_geometry as ng


# OURS: this direction passes OCCT's self-intersection check before/after STEP.
# Both the original Z direction and positive-X variant fold this curved face.
DIRECTION = [-.13, .27, .09]


def require(ok, label):
    if not ok:
        raise AssertionError(label)


def measure(original, imported, factor=1., mode=0):
    a, b = (ob.shape_to_bytes(shape, triangles=False) for shape in (original, imported))
    report = (ctypes.c_double * 15)()
    with ng._lock:
        fn = ng._load_locked().library.narwhal_geometry_core_step_witness_v1
        fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t,
                       ctypes.c_double, ctypes.c_uint32, ctypes.POINTER(ctypes.c_double)]
        fn.restype = ctypes.c_int32
        status = fn(a, len(a), b, len(b), factor, mode, report)
    refusal = {1: 'topology: invalid, open, misoriented or not the exact spline prism',
               2: 'position/scale: bounding box error', 3: 'position: anchor error',
               4: 'correspondence: spline basis or count', 5: 'correspondence: surface poles',
               6: 'correspondence: edge poles', 7: 'correspondence: knots/weights/trims',
               8: 'correspondence: face/edge incidence', 9: 'volume: signed mass or relative error',
               10: 'position: centroid error'}
    require(status == 0, refusal.get(status, f'STEP native oracle refused ({status})'))
    return dict(zip(('surface_pole_error_mm', 'edge_pole_error_mm', 'basis_error', 'faces', 'edges',
                     'volume_mm3', 'volume_relative_error', 'bbox_error_mm', 'centroid_error_mm'),
                    report[:9]), bounds_mm=list(report[9:]))


def topology(shape):
    measure(shape, shape, mode=2)


def correspondence(original, imported, factor=1.):
    return measure(original, imported, factor, mode=1)


def verify_roundtrip(original, imported, file_units, unit='MM'):
    expected, factor = {'MM': (['millimetre'], 1.), 'INCH': (['INCH'], 25.4)}[unit]
    require(file_units == expected, f'units: {file_units!r} != {expected!r}')
    return dict(measure(original, imported, factor), units=file_units)


def roundtrip(shape, unit='MM'):
    with tempfile.TemporaryDirectory(prefix='surfacing-step-') as tmp:
        path = Path(tmp)/'freeform-prism.step'
        size = ob.export_step(shape, str(path), unit=unit)
        require(size == path.stat().st_size and size > 0, 'STEP export: nonempty file')
        loaded = ob.import_step(str(path), unit='MM')
        require(len(loaded['solids']) == 1, 'STEP import: one solid')
        require(not any(loaded[k] for k in ('shells', 'faces', 'edges')),
                'STEP import: no loose components')
        return loaded['solids'][0], loaded['file_units']


def derived_prism(open_face):
    recipe = dict(kind='prism', a=ob.native_master_recipe(open_face), dir=DIRECTION)
    return ob.transform(ob.from_recipe(recipe), MATRIX)


def interior_mutant(open_face):
    """Change an interior coefficient with support clear of all constrained sections."""
    changed, deviation = change_only_interior(open_face, ob)
    print(f'MEASURED interior corruption: {deviation:.9g} model units; constraints unchanged')
    return changed


def mutated_export(original, open_face, mutation):
    if mutation == 'interior':
        bad = derived_prism(interior_mutant(open_face))
    elif mutation == 'origin':
        bad = ob.transform(original, [1,0,0,-13, 0,1,0,4, 0,0,1,-2, 0,0,0,1])
    elif mutation == 'scale':
        bad = ob.transform(original, [25.4,0,0,0, 0,25.4,0,0, 0,0,25.4,0, 0,0,0,1])
    else:
        require(mutation == 'units', 'unknown mutation')
        bad = original
    imported, units = roundtrip(bad, 'INCH' if mutation == 'units' else 'MM')
    topology(imported)  # Corruption must be geometric, not merely an invalid solid.
    return imported, units


class StepRoundtripTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.open_face = build().shape
        cls.prism = derived_prism(cls.open_face)
        cls.source_data = ob.shape_to_bytes(cls.prism, triangles=False)
        witness(cls.open_face, 3)  # Still one OPEN rational face, not an invented solid.
        topology(cls.prism)

    def test_roundtrip_units_and_geometry(self):
        for unit in ('MM', 'INCH'):
            with self.subTest(unit=unit):
                imported, units = roundtrip(self.prism, unit)
                report = verify_roundtrip(self.prism, imported, units, unit)
                print('MEASURED STEP', json.dumps(report, sort_keys=True))
        self.assertEqual(ob.shape_to_bytes(self.prism, triangles=False), self.source_data)
        witness(self.open_face, 3)

    def test_corruptions_red_then_restored_green(self):
        for mutation in ('origin', 'scale', 'units', 'interior'):
            with self.subTest(mutation=mutation):
                bad, units = mutated_export(self.prism, self.open_face, mutation)
                if mutation == 'interior':
                    # Isolate the interior guard: do not let volume/bbox catch it first.
                    with self.assertRaisesRegex(AssertionError, 'correspondence: surface poles') as caught:
                        correspondence(self.prism, bad)
                else:
                    guard = 'units:' if mutation == 'units' else 'position/scale:'
                    with self.assertRaisesRegex(AssertionError, guard) as caught:
                        verify_roundtrip(self.prism, bad, units)
                print(f'RED {mutation}: {caught.exception}')
                restored, units = roundtrip(self.prism)
                verify_roundtrip(self.prism, restored, units)
                self.assertEqual(ob.shape_to_bytes(self.prism, triangles=False), self.source_data)
                print(f'GREEN restored after {mutation}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mutation', choices=('origin', 'scale', 'units', 'interior'))
    args, rest = parser.parse_known_args()
    if args.mutation:
        face = build().shape
        prism = derived_prism(face)
        topology(prism)
        imported, units = mutated_export(prism, face, args.mutation)
        if args.mutation == 'interior':
            correspondence(prism, imported)
        else:
            verify_roundtrip(prism, imported, units)
        print('UNEXPECTED GREEN: corruption survived the intended guard')
        raise SystemExit(0)
    unittest.main(argv=[__file__, *rest], verbosity=2)
