#!/usr/bin/env python3
"""No GPU/context/dependencies: mathematical and strict GPU-interface grid tests.

Run: python3 -B spike/test_grid_render.py
     python3 -B spike/test_grid_render.py --mutations

The optional mutation run compiles broken copies IN MEMORY, observes failures,
then reruns the restored module. It never edits source or leaves stale bytecode.
The stub validates the Blender call contract, NOT real GLSL compilation/pixels.
"""
import importlib.util
import io
import math
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = '_grid_render_tests'
pkg = types.ModuleType(PACKAGE)
pkg.__path__ = [str(ROOT / 'narwhal3d')]
sys.modules[PACKAGE] = pkg


def load(name, source=None):
    path = ROOT / 'narwhal3d' / (name + '.py')
    spec = importlib.util.spec_from_file_location(PACKAGE + '.' + name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    # Source execution deliberately bypasses both reading and writing .pyc files.
    exec(compile(path.read_text() if source is None else source, str(path), 'exec'),
         module.__dict__)
    return module


grid = load('grid')
cplane = load('cplane')
render = load('grid_render')


class ParameterAndQuadTests(unittest.TestCase):
    def test_retired_python_reference_functions_absent(self):
        for name in ('interval_coverage', 'density_fade', 'lattice_coverage',
                     'reference_coverage', 'reference_ink'):
            self.assertFalse(hasattr(render, name), f'retired symbol still present: {name}')

    def test_exact_legacy_extent_clamping(self):
        for count in (-3, 0, 1, 7, 23):
            for every in (-2, 0, 1, 5, 50):
                settings = grid.GridSettings(spacing=2.5, line_count=count, major_every=every)
                params = render.grid_parameters(settings)
                extent = params[0] * params[1]
                segments = grid.grid_segments(cplane.WORLD_TOP, settings)
                points = [p for lines in segments.values() for segment in lines for p in segment]
                self.assertEqual(extent, max(p[0] for p in points))
                self.assertEqual(-extent, min(p[1] for p in points))
                self.assertEqual(params, (2.5, float(max(1, count)), float(max(1, every)), 1.0))

    def test_three_fixtures_uniform_parity(self):
        # Exact uniform outputs captured before Rust retirement:
        fixtures = (
            ('default', grid.GridSettings(), 1.0, (1.0, 200.0, 10.0, 1.0)),
            ('fine_spacing', grid.GridSettings(spacing=0.1, line_count=100, major_every=10),
             1.0, (0.1, 100.0, 10.0, 1.0)),
            ('see_through', grid.GridSettings(spacing=2.5, line_count=23, major_every=5),
             1.5, (2.5, 23.0, 5.0, 1.5)),
        )
        for label, settings, line_width, expected in fixtures:
            with self.subTest(fixture=label):
                self.assertEqual(render.grid_parameters(settings, line_width), expected)

    def test_arbitrary_plane_quad_preserves_world_frame(self):
        planes = (cplane.WORLD_TOP, cplane.WORLD_FRONT, cplane.WORLD_RIGHT,
                  cplane.CPlane((17, -11, 23), (1, 2, 3), (2, -1, 0)))
        for plane in planes:
            data = render.quad_data(plane, 17.5)
            self.assertEqual(data['plane_co'], ((-17.5, -17.5), (17.5, -17.5),
                                               (17.5, 17.5), (-17.5, 17.5)))
            for pos, uv in zip(data['pos'], data['plane_co']):
                local = plane.from_world(pos)
                for a, b in zip(local, (*uv, 0)):
                    self.assertAlmostEqual(a, b)
            self.assertEqual(render.TRIANGLES, ((0, 1, 2), (0, 2, 3)))

    def test_hidden_invalid_settings(self):
        self.assertIsNone(render.grid_parameters(grid.GridSettings(show_grid=False, show_axes=False)))
        for step in (0, -1, float('nan'), float('inf')):
            self.assertIsNone(render.grid_parameters(grid.GridSettings(spacing=step)))
        for width in (0, -1, float('nan'), float('inf')):
            with self.assertRaises(ValueError):
                render.grid_parameters(grid.GridSettings(), width)
        with self.assertRaises(ValueError):
            render.grid_parameters(grid.GridSettings(spacing=1e31))

    def test_missing_native_library_fails_closed(self):
        saved_lib, saved_fn = render._bound_lib, render._fn_params
        try:
            render._bound_lib = None
            render._fn_params = None
            with patch.object(render.native_textfield, 'library',
                              side_effect=RuntimeError('missing ui_core')):
                with self.assertRaises(render.GridRenderNativeError):
                    render.grid_parameters(grid.GridSettings())
        finally:
            render._bound_lib, render._fn_params = saved_lib, saved_fn


class Vector(tuple):
    def __new__(cls, values):
        return super().__new__(cls, values)

    def __sub__(self, other):
        return Vector(a - b for a, b in zip(self, other))

    def __neg__(self):
        return Vector(-a for a in self)

    def __mul__(self, scalar):
        return Vector(a * scalar for a in self)

    def normalized(self):
        length = math.sqrt(sum(a * a for a in self))
        return self * (1 / length)


class Matrix:
    def __init__(self, translation=(0, 0, 0)):
        self.translation = Vector(translation)
        self.col = [None, None, types.SimpleNamespace(xyz=Vector((0, 0, 1)))]

    def inverted(self):
        return Matrix((0, 0, 10))

    def __matmul__(self, other):
        return ('projection @ model-view', tuple(other.translation))


class ShaderInfo:
    def __init__(self):
        self.uniforms, self.inputs, self.outputs = [], [], []

    def push_constant(self, kind, name):
        self.uniforms.append((kind, name))

    def vertex_in(self, slot, kind, name):
        self.inputs.append((slot, kind, name))

    def vertex_out(self, interface):
        self.interface = interface

    def fragment_out(self, slot, kind, name):
        self.outputs.append((slot, kind, name))

    def vertex_source(self, source):
        self.vertex = source

    def fragment_source(self, source):
        self.fragment = source


class Interface:
    def __init__(self, name):
        self.name, self.varyings = name, []

    def smooth(self, kind, name):
        self.varyings.append((kind, name))


class FakeGPU:
    """Strict draw/interface fake; does not purport to compile GLSL."""
    def __init__(self):
        self.types = types.SimpleNamespace(GPUStageInterfaceInfo=Interface, GPUShaderCreateInfo=ShaderInfo)
        self.shader = types.SimpleNamespace(create_from_info=self.compile_interface)
        self.state = types.SimpleNamespace()
        self.current = {'blend': 'ALPHA', 'depth_test': 'GREATER', 'depth_mask': True}
        for name in self.current:
            setattr(self.state, name + '_get', lambda name=name: self.current[name])
            setattr(self.state, name + '_set', lambda value, name=name: self.current.__setitem__(name, value))
        self.stack, self.translation = [], (0, 0, 0)
        self.matrix = types.SimpleNamespace(push=self.push, pop=self.pop, translate=self.translate,
                    get_projection_matrix=Matrix,
                    get_model_view_matrix=lambda: Matrix(self.translation))
        self.compiles, self.batches, self.draws = 0, [], []
        self.values, self.fail_draw = {}, False

    def push(self):
        self.stack.append(self.translation)

    def pop(self):
        self.translation = self.stack.pop()

    def translate(self, value):
        self.translation = value

    def compile_interface(self, info):
        self.compiles += 1
        self.info = info
        assert len(set(name for _, name in info.uniforms)) == len(info.uniforms)
        assert info.inputs == [(0, 'VEC3', 'pos'), (1, 'VEC2', 'plane_co')]
        assert info.interface.varyings == [('VEC2', 'planeCoord')]
        assert info.outputs == [(0, 'VEC4', 'fragColor')]
        self.kinds = dict((name, kind) for kind, name in info.uniforms)
        return types.SimpleNamespace(bind=lambda: None,
                    uniform_float=lambda name, value: self.uniform(name, value, False),
                    uniform_bool=lambda name, value: self.uniform(name, value, True))

    def uniform(self, name, value, boolean):
        assert name in self.kinds, name
        assert (self.kinds[name] == 'BOOL') == boolean, name
        self.values[name] = value

    def batch(self, shader, primitive, data, *, indices):
        assert primitive == 'TRIS'
        assert set(data) == {'pos', 'plane_co'}
        assert len(data['pos']) == len(data['plane_co']) == 4
        assert len(indices) == 2
        self.batches.append((data, indices))
        return types.SimpleNamespace(draw=self.submit)

    def submit(self, shader):
        self.draws.append((dict(self.current), dict(self.values)))
        if self.fail_draw:
            raise RuntimeError('intentional stub draw failure')


class DrawTests(unittest.TestCase):
    def setUp(self):
        render.clear_cache()
        self.gpu = FakeGPU()
        self.patch = patch.dict(sys.modules, {'gpu': self.gpu,
                    'gpu_extras': types.ModuleType('gpu_extras'),
                    'gpu_extras.batch': types.SimpleNamespace(batch_for_shader=self.gpu.batch)})
        self.patch.start()
        self.addCleanup(self.patch.stop)
        self.addCleanup(render.clear_cache)
        self.settings = grid.GridSettings(line_count=23, major_every=5)
        self.region = types.SimpleNamespace(width=800, height=600)
        self.view = types.SimpleNamespace(view_matrix=Matrix(), view_location=Vector((0, 0, 0)),
                                         view_distance=100, is_perspective=True)
        self.colors = dict(background=(244, 247, 251), minor=(217, 224, 232),
                           major=(193, 204, 218), xaxis=(219, 89, 99), yaxis=(104, 165, 128))

    def draw(self, **kwargs):
        return render.draw(cplane.WORLD_FRONT, self.settings, self.region, self.view,
                           **dict(self.colors, **kwargs))

    def test_shader_interface_and_filter_support(self):
        self.assertTrue(self.draw())
        info = self.gpu.info
        expected = {'gridMatrix', 'gridParams', 'backgroundColor', 'minorColor', 'majorColor',
                    'xAxisColor', 'yAxisColor', 'showGrid', 'showAxes', 'multiplyBlend', 'srgbTarget'}
        self.assertEqual(set(self.gpu.kinds), expected)
        self.assertEqual(set(self.gpu.values), expected - {'srgbTarget'})
        self.assertIn('gridMatrix * vec4(pos, 1.0)', info.vertex)
        # Structural shader guards supplement (never replace) the mathematical tests.
        for token in ('fwidth(q)', 'dFdx(q)', 'dFdy(q)', 'smoothstep(0.25, 0.5,',
                      'pulseIntegral(hi', 'pulseIntegral(lo', '0.25 * every',
                      'targetColor(backgroundColor)', 'targetColor(line)'):
            self.assertIn(token, info.fragment)
        self.assertLess(info.fragment.index('fwidth(q)'), info.fragment.index('discard;'))

    def test_single_quad_depth_nudge_uniforms_and_state_restored(self):
        original = dict(self.gpu.current)
        for perspective in (True, False):
            self.view.is_perspective = perspective
            for see_through in (False, True):
                metrics = {}
                self.assertTrue(self.draw(see_through=see_through, metrics=metrics))
                state, uniforms = self.gpu.draws[-1]
                self.assertEqual(state, dict(blend='MULTIPLY', depth_mask=False,
                                 depth_test='ALWAYS' if see_through else 'LESS_EQUAL'))
                self.assertEqual(uniforms['gridMatrix'], ('projection @ model-view', (0, 0, -.01)))
                self.assertEqual(uniforms['gridParams'], (1, 23, 5, 1))
                self.assertTrue(uniforms['showGrid'] and uniforms['showAxes'])
                self.assertEqual(metrics['vertices'], 4)
                self.assertEqual(metrics['triangles'], 2)
                self.assertEqual(metrics['extent'], 23)
                self.assertTrue(metrics['submitted'])
                self.assertEqual(self.gpu.current, original)
                self.assertEqual(self.gpu.stack, [])
                self.assertEqual(self.gpu.translation, (0, 0, 0))
        self.assertEqual(len(self.gpu.batches), 1)
        self.assertEqual(len(self.gpu.draws), 4)

    def test_oblique_camera_nudge_and_distance_floor(self):
        self.view.view_location = Vector((3, 4, 10))
        self.view.view_distance = 0
        self.draw()
        translation = self.gpu.values['gridMatrix'][1]
        for a, b in zip(translation, (6e-8, 8e-8, 0)):
            self.assertAlmostEqual(a, b, places=15)

    def test_failure_restores_gpu_state_and_does_not_claim_submission(self):
        self.gpu.fail_draw = True
        original = dict(self.gpu.current)
        metrics = {}
        with self.assertRaisesRegex(RuntimeError, 'intentional'):
            self.draw(metrics=metrics)
        self.assertEqual(self.gpu.current, original)
        self.assertEqual(self.gpu.stack, [])
        self.assertEqual(self.gpu.translation, (0, 0, 0))
        self.assertFalse(metrics['submitted'])

    def test_current_theme_uniforms_and_color_independent_cache(self):
        theme = types.SimpleNamespace(VIEWPORT_BG=(244, 247, 251), GRID_MINOR=(217, 224, 232),
                GRID_MAJOR=(193, 204, 218), AXIS_X=(219, 89, 99), AXIS_Y=(104, 165, 128))
        with patch.object(pkg, 'design', theme, create=True):
            def themed():
                metrics = {}
                render.draw(cplane.WORLD_FRONT, self.settings, self.region, self.view, metrics=metrics)
                return metrics
            self.assertFalse(themed()['cache_hit'])
            self.assertEqual(self.gpu.values['minorColor'], tuple(c / 255 for c in theme.GRID_MINOR))
            theme.VIEWPORT_BG, theme.GRID_MINOR, theme.GRID_MAJOR = (44,) * 3, (58,) * 3, (81,) * 3
            theme.AXIS_X, theme.AXIS_Y = (200, 58, 58), (58, 184, 74)
            self.assertTrue(themed()['cache_hit'])
            self.assertFalse(self.gpu.values['multiplyBlend'])
            self.assertEqual(self.gpu.draws[-1][0]['blend'], 'ADDITIVE')
            for uniform, color in (('backgroundColor', theme.VIEWPORT_BG), ('minorColor', theme.GRID_MINOR),
                                   ('majorColor', theme.GRID_MAJOR), ('xAxisColor', theme.AXIS_X),
                                   ('yAxisColor', theme.AXIS_Y)):
                self.assertEqual(self.gpu.values[uniform], tuple(c / 255 for c in color))
        self.assertEqual(self.gpu.compiles, 1)
        self.assertEqual(len(self.gpu.batches), 1)
        self.settings.major_every = 3
        self.settings.show_grid = False
        self.draw()
        self.assertEqual(len(self.gpu.batches), 1)
        self.assertEqual(self.gpu.values['gridParams'][2], 3)
        self.assertFalse(self.gpu.values['showGrid'])
        self.settings.spacing = 2
        self.draw()
        self.assertEqual(len(self.gpu.batches), 2)

    def test_frame_cache_bounded_and_clearable(self):
        for i in range(render.CACHE_LIMIT + 3):
            plane = cplane.CPlane((i, 0, 0))
            render.draw(plane, self.settings, self.region, self.view, **self.colors)
            self.assertLessEqual(len(render._batches), render.CACHE_LIMIT)
        self.assertEqual(len(self.gpu.batches), render.CACHE_LIMIT + 3)
        render.clear_cache()
        self.draw()
        self.assertEqual(self.gpu.compiles, 2)

    def test_three_fixtures_draw_uniforms(self):
        fixtures = (
            ('default', grid.GridSettings(), 1.0, False, (1.0, 200.0, 10.0, 1.0), 'LESS_EQUAL'),
            ('fine_spacing', grid.GridSettings(spacing=0.1, line_count=100, major_every=10),
             1.0, False, (0.1, 100.0, 10.0, 1.0), 'LESS_EQUAL'),
            ('see_through', grid.GridSettings(spacing=2.5, line_count=23, major_every=5),
             1.5, True, (2.5, 23.0, 5.0, 1.5), 'ALWAYS'),
        )
        for label, settings, line_width, see_through, expected_params, expected_depth in fixtures:
            with self.subTest(fixture=label):
                self.settings = settings
                self.assertTrue(self.draw(see_through=see_through, line_width=line_width))
                state, uniforms = self.gpu.draws[-1]
                self.assertEqual(uniforms['gridParams'], expected_params)
                self.assertEqual(state['depth_test'], expected_depth)

    def test_no_gpu_import_or_draw_for_hidden_or_missing_view(self):
        with patch.dict(sys.modules, {'gpu': None}):
            self.settings.show_axes = self.settings.show_grid = False
            metrics = {}
            self.assertFalse(self.draw(metrics=metrics))
            self.assertEqual(metrics['vertices'], 0)
            self.settings.show_grid = True
            self.region.width = 0
            self.assertFalse(self.draw())
            self.region.width = 800
            self.assertFalse(render.draw(cplane.WORLD_TOP, self.settings, None, self.view))
            self.assertFalse(render.draw(cplane.WORLD_TOP, self.settings, self.region, None))
            self.assertIsNotNone(load('grid_render'))
        self.assertEqual(self.gpu.compiles, 0)


def suite():
    return unittest.TestSuite(unittest.defaultTestLoader.loadTestsFromTestCase(cls)
                              for cls in (ParameterAndQuadTests, DrawTests))


def mutation_proofs():
    global render
    good = render
    source = (ROOT / 'narwhal3d/grid_render.py').read_text()
    shader = (ROOT / 'narwhal3d/shaders/grid.frag.glsl').read_text()
    mutants = (
        ('leaked depth mask', 'gpu.state.depth_mask_set(old_mask)', 'gpu.state.depth_mask_set(False)'),
        ('fixed shader footprint', 'fwidth(q)', 'vec2(0.05)', 'glsl'),
        ('ignored see_through depth test', "depth = 'ALWAYS' if see_through else 'LESS_EQUAL'", "depth = 'LESS_EQUAL'"),
    )
    failures = []
    try:
        for label, old, new, *where in mutants:
            text = shader if where else source
            if text.count(old) != 1:
                raise AssertionError('mutation anchor is not unique: ' + label)
            if where:  # the fragment stage lives in its GLSL data file
                render = load('grid_render')
                render.FRAGMENT_SOURCE = shader.replace(old, new)
            else:
                render = load('grid_render', source.replace(old, new))
            stream = io.StringIO()
            result = unittest.TextTestRunner(stream=stream).run(suite())
            detected = bool(result.failures) and not result.errors
            print(('RED observed: ' if detected else 'MUTATION NOT VALIDATED: ') + label)
            if not detected:
                print(stream.getvalue())
                failures.append(label)
    finally:
        render = good
        sys.modules[PACKAGE + '.grid_render'] = good
    if failures:
        raise AssertionError(failures)
    print(f'{len(mutants)}/{len(mutants)} mutations detected; original source untouched.')


if __name__ == '__main__':
    if '--mutations' in sys.argv:
        mutation_proofs()
    result = unittest.TextTestRunner(verbosity=2).run(suite())
    sys.exit(not result.wasSuccessful())
