"""Independent whole-NURBS correspondence oracle for Freeform persistence tests.

Native test oracle, independent of the producer. These paths preserve the tensor-product basis, so compare
all coefficients rather than mistaking constrained isocurves for the full surface.
"""
import ctypes
def assert_interior_equal(actual, expected, ob, matrix=None):
    from narwhal3d import native_geometry

    a, b = (ob.shape_to_bytes(s, triangles=False) for s in (actual, expected))
    pointer = ctypes.POINTER(ctypes.c_double)
    errors = (ctypes.c_double * 3)()
    with native_geometry._lock:
        binding = native_geometry._load_locked()
        compare = binding.library.narwhal_geometry_core_compare_surface_coefficients_v1
        compare.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t,
                            pointer, pointer]
        compare.restype = ctypes.c_int32
        status = compare(a, len(a), b, len(b),
                         None if matrix is None else (ctypes.c_double * 12)(*matrix[:12]), errors)
    assert status == 0, {1: 'interior: NURBS basis changed', 2: 'interior: knots changed'}.get(
        status, f'interior: coefficient comparison refused ({status})')
    pole_error, weight_error, poles = errors
    assert pole_error < 1e-9, f'interior: pole error {pole_error:.6g}'
    assert weight_error < 1e-12, f'interior: weight error {weight_error:.6g}'
    return dict(pole_error=pole_error, weight_error=weight_error, poles=int(poles))


def change_only_interior(shape, ob):
    from narwhal3d import native_geometry

    data = ob.shape_to_bytes(shape, triangles=False)
    witness = ctypes.c_double()
    with native_geometry._lock:
        build = native_geometry._load_locked().library.narwhal_geometry_core_interior_corruption_v1
        bytep = ctypes.POINTER(ctypes.c_ubyte)
        build.argtypes = [ctypes.c_char_p, ctypes.c_size_t, bytep, ctypes.c_size_t,
                          ctypes.POINTER(ctypes.c_double)]
        build.restype = ctypes.c_int64
        size = build(data, len(data), None, 0, ctypes.byref(witness))
        assert 0 < size <= native_geometry.MAX_BUFFER_BYTES, f'interior fixture refused ({size})'
        output = (ctypes.c_ubyte * size)()
        assert build(data, len(data), output, size, ctypes.byref(witness)) == size
    assert witness.value > 1e-4
    return ob.shape_from_bytes(bytes(output), 'TopoDS_Face'), witness.value


if __name__=='__main__':
    import unittest
    from test_surfacing_freeform import FreeformTests
    suite=unittest.TestSuite([FreeformTests('test_interior_only_corruption'),
                             FreeformTests('test_recipe_transforms_and_sources')])
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())
