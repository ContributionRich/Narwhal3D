"""Background display-picking regressions; Main runs Blender, never a GUI/build.

  tools/blender-5.2.2-linux-x64/blender -b --factory-startup --python-exit-code 1 \
      --python spike/test_pick_candidates.py -- --mutations

Requires the existing packaged Rust selection core (or NARWHAL_SELECTION_CORE).
Actual r3 geometry, Blender objects, view3d_utils and the Rust triangle BVH; the small
adapter supplies display samples/parts, not ui.py or the application lifecycle.
Box triangles are viewport data only, never substituted for document geometry.
Known edge-only shaded occlusion regression is a hard assertion, not an xfail.
"""
import io
import time
from pathlib import Path
import sys
from types import ModuleType, SimpleNamespace as NS
import unittest
from unittest.mock import patch

import bpy
import bpy_extras.view3d_utils as v3u
from mathutils import Matrix, Vector
import rhino3dm as r3

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1] / 'narwhal3d'
PACKAGE = ModuleType('_pick_candidate_tests')
PACKAGE.__path__ = [str(ROOT)]
sys.modules[PACKAGE.__name__] = PACKAGE
SOURCES = {name: (ROOT / (name + '.py')).read_text()
           for name in ('native_selection', 'subobject', 'pick_candidates')}


def load(name, source=None):
    module = ModuleType(PACKAGE.__name__ + '.' + name)
    module.__package__, module.__file__ = PACKAGE.__name__, str(ROOT / (name + '.py'))
    sys.modules[module.__name__] = module
    setattr(PACKAGE, name, module)
    exec(compile(SOURCES[name] if source is None else source, module.__file__, 'exec'),
         module.__dict__)
    return module


native = load('native_selection')
load('subobject')
picker = load('pick_candidates')


class DisplayAdapter:
    CURVE_PICK_PX = SUBOBJECT_PICK_PX = 8.0

    def __init__(self):
        self.rows, self.parts, self.objects, self.meshes = [], {}, [], []
        self.key = 0
        self.bridge = NS(display_visible=lambda ob: not ob.hide_viewport and not ob.hide_get(),
                         curve_segments=lambda curve: [(0, self._curve_points(curve), ())])

    def _doc_rows(self):
        return self.rows

    def _doc_key(self):
        return id(self), self.key

    def _unpickable_names_cached(self):
        return {ob.name for ob in self.objects if ob.hide_select}

    def _brep_parts_all(self, names=None):
        self.extracted = getattr(self, 'extracted', [])
        if names is None:
            self.extracted.append(None)
            return self.parts
        self.extracted.append(frozenset(names))
        return {name: parts for name, parts in self.parts.items() if name in names}

    @staticmethod
    def _curve_points(curve):
        return tuple((p.X, p.Y, p.Z) for p in (curve.PointAtStart, curve.PointAtEnd))

    @staticmethod
    def _view_depth(rv, point):
        return -(rv.view_matrix @ Vector(point)).z

    def _project_with_depth(self, region, rv, point):
        q = v3u.location_3d_to_region_2d(region, rv, Vector(point))
        return None if q is None else (q.x, q.y, self._view_depth(rv, point))

    def add(self, label, geom, mesh=None):
        ob = bpy.data.objects.new('PickTest_' + label, mesh)
        bpy.context.scene.collection.objects.link(ob)
        self.objects.append(ob)
        self.rows.append((ob.name, None, None, geom, r3.ObjectAttributes()))
        return ob

    def line(self, label, y=0.0, z=0.0):
        return self.add(label, r3.LineCurve(r3.Point3d(-.3, y, z), r3.Point3d(.3, y, z)))

    def box(self, label, low=(-.4, -.4, -.4), high=(.4, .4, 0.0)):
        x, y, z = low
        X, Y, Z = high
        vertices = ((x, y, z), (X, y, z), (X, Y, z), (x, Y, z),
                    (x, y, Z), (X, y, Z), (X, Y, Z), (x, Y, Z))
        faces = ((0, 3, 2, 1), (4, 5, 6, 7), (0, 1, 5, 4),
                 (1, 2, 6, 5), (2, 3, 7, 6), (3, 0, 4, 7))
        edges = ((0, 1), (1, 2), (2, 3), (3, 0), (4, 5), (5, 6),
                 (6, 7), (7, 4), (0, 4), (1, 5), (2, 6), (3, 7))
        mesh = bpy.data.meshes.new('PickTest_display')
        self.meshes.append(mesh)
        mesh.from_pydata(vertices, [], faces)
        mesh.update()
        geom = r3.Brep.CreateFromBox(r3.Box(r3.BoundingBox(r3.Point3d(*low), r3.Point3d(*high))))
        ob = self.add(label, geom, mesh)
        # Real Blender loop triangles, grouped by their display face index.
        mesh.calc_loop_triangles()
        self.parts[ob.name] = {
            'edges': [(i, tuple(vertices[j] for j in edge)) for i, edge in enumerate(edges)],
            'faces': [(i, tuple(tuple(vertices[j] for j in t.vertices)
                              for t in mesh.loop_triangles if t.polygon_index == i))
                      for i in range(len(faces))],
            'vertices': list(enumerate(vertices)),
        }
        return ob

    def frame(self, label):
        """A flat square frame: four display bars around an EMPTY square hole."""
        outer, inner = .4, .2
        vertices = ((-outer, -outer, 0), (outer, -outer, 0), (outer, outer, 0), (-outer, outer, 0),
                    (-inner, -inner, 0), (inner, -inner, 0), (inner, inner, 0), (-inner, inner, 0))
        faces = ((0, 1, 5, 4), (1, 2, 6, 5), (2, 3, 7, 6), (3, 0, 4, 7))
        edges = ((0, 1), (1, 2), (2, 3), (3, 0), (4, 5), (5, 6), (6, 7), (7, 4))
        mesh = bpy.data.meshes.new('PickTest_frame')
        self.meshes.append(mesh)
        mesh.from_pydata(vertices, [], faces)
        mesh.update()
        mesh.calc_loop_triangles()
        ob = self.add(label, r3.Mesh(), mesh)
        self.parts[ob.name] = {
            'edges': [(i, tuple(vertices[j] for j in edge)) for i, edge in enumerate(edges)],
            'faces': [(i, tuple(tuple(vertices[j] for j in t.vertices)
                              for t in mesh.loop_triangles if t.polygon_index == i))
                      for i in range(len(faces))],
            'vertices': list(enumerate(vertices)),
        }
        return ob

    def close(self):
        for ob in self.objects:
            bpy.data.objects.remove(ob, do_unlink=True)
        for mesh in self.meshes:
            bpy.data.meshes.remove(mesh)


class PickCandidateTests(unittest.TestCase):
    def setUp(self):
        picker.clear()
        self.ui = DisplayAdapter()
        self.addCleanup(self.ui.close)
        self.addCleanup(picker.clear)
        self.region = NS(width=800, height=600)
        view = Matrix.Translation((0, 0, -5))
        projection = Matrix.Diagonal((1.0, 1.0, -.1, 1.0))
        self.rv = NS(view_matrix=view, perspective_matrix=projection @ view,
                     is_perspective=False, view_perspective='ORTHO')
        self.space = NS(region_3d=self.rv, shading=NS(type='WIREFRAME'))

    def hits(self, mode='object', xy=(400, 300), declined=False):
        if declined:
            with patch.object(native, 'nearest_projected_polylines', return_value=None):
                return picker.at(self.ui, None, self.space, self.region, *xy, mode=mode)
        real = native.nearest_projected_polylines
        calls = []
        def measured(*args, **kwargs):
            self.assertIs(kwargs.get('with_distances'), True)
            result = real(*args, **kwargs)
            self.assertIsNotNone(result, native.backend_status())
            calls.append(result)
            return result
        with patch.object(native, 'nearest_projected_polylines', side_effect=measured):
            result = picker.at(self.ui, None, self.space, self.region, *xy, mode=mode)
        self.assertEqual(len(calls), 1, 'native path must actually execute')
        return result

    def keys(self, mode='object', xy=(400, 300)):
        actual = [c.key for c in self.hits(mode, xy)]
        # The selection core is required: a declined batch measures no curve, edge or
        # point candidate (there is no Python distance loop), so it can only drop hits.
        declined = [c.key for c in self.hits(mode, xy, declined=True)]
        self.assertEqual(declined, [key for key in actual if key in declined],
                         'a declined native batch only drops candidates, in order')
        self.assertEqual(len(actual), len(set(actual)), 'no duplicated face/edge candidates')
        return actual

    def test_all_near_curves_point_and_off_aperture_miss(self):
        a = self.ui.line('near0')
        b = self.ui.line('near1', y=.02)  # Six pixels, not only the nearest curve.
        p = self.ui.add('point', r3.Point(r3.Point3d(.01, 0, 0)))  # Four pixels.
        far = self.ui.line('far', y=.04)  # Twelve pixels, beyond the aperture.
        keys = self.keys()
        self.assertEqual(keys, [(a.name, 'Object', 0), (p.name, 'Object', 0),
                                (b.name, 'Object', 0)])
        self.assertNotIn((far.name, 'Object', 0), keys)
        self.assertEqual(self.keys(xy=(750, 550)), [])
        self.assertEqual(set(self.keys('part')), {(a.name, 'Segment', 0), (b.name, 'Segment', 0)})
        self.assertEqual(self.keys('edge'), [])

    def test_declined_or_missing_core_never_measures_curves_in_python(self):
        a = self.ui.line('decline0')
        p = self.ui.add('point', r3.Point(r3.Point3d(.01, 0, 0)))
        self.assertEqual(self.keys(), [(a.name, 'Object', 0), (p.name, 'Object', 0)])
        self.assertEqual([c.key for c in self.hits(declined=True)], [])
        self.assertFalse(hasattr(picker, '_fallback_hits'))
        with patch.dict('os.environ', {'NARWHAL_SELECTION_CORE': '/nonexistent/libnarwhal_selection_core.so'}):
            native._reset_for_tests()
            try:
                with self.assertRaisesRegex(native.SelectionCoreUnavailable,
                                            'required native selection core'):
                    picker.at(self.ui, None, self.space, self.region, 400, 300, mode='object')
            finally:
                native._reset_for_tests()

    def test_component_samples_accept_native_point3d(self):
        curve = self.ui.line('native_points')
        self.ui.bridge.curve_segments = lambda geom: [(0, (geom.PointAtStart, geom.PointAtEnd), ())]
        try:
            keys = self.keys('part')
        except TypeError as exc:
            self.fail('Native Point3d display samples must be adapted: ' + str(exc))
        self.assertEqual(keys, [(curve.name, 'Segment', 0)])

    def test_hidden_locked_and_missing_display_objects_filtered_after_cache(self):
        visible = self.ui.line('visible')
        hidden = self.ui.line('hidden')
        locked = self.ui.line('locked')
        first = picker.collect(self.ui, 'object')
        self.assertIs(picker.collect(self.ui, 'object'), first)
        self.assertEqual(len(first[0]), 3)
        hidden.hide_viewport, locked.hide_select = True, True
        self.ui.rows.append(('PickTest_missing', None, None,
                             r3.Point(r3.Point3d(0, 0, 0)), r3.ObjectAttributes()))
        self.assertEqual(self.keys(), [(visible.name, 'Object', 0)])
        hidden.hide_viewport, locked.hide_select = False, False
        self.assertEqual(len(self.keys()), 3)

    def test_edge_and_both_adjacent_faces_inside_aperture(self):
        box = self.ui.box('adjacent')
        # Two pixels inside the top/front boundary: the front face is edge-on,
        # so its boundary, not a ray-interior intersection, must qualify.
        keys = self.keys('part', (400, 182))
        for key in ((box.name, 'Edge', 4), (box.name, 'Face', 1), (box.name, 'Face', 2)):
            self.assertIn(key, keys)
        self.assertLess(keys.index((box.name, 'Edge', 4)), keys.index((box.name, 'Face', 1)))
        self.assertFalse(any(key[1] == 'Vertex' for key in keys))
        edge_keys = self.keys('edge', (400, 182))
        self.assertIn((box.name, 'Edge', 4), edge_keys)
        self.assertTrue(all(key[1] == 'Edge' for key in edge_keys))

    def test_face_interior_uses_actual_bvh_not_boundary_distance(self):
        box = self.ui.box('interior')
        candidates, _, _ = picker.collect(self.ui, 'part')
        top = next(c for c in candidates if c.key == (box.name, 'Face', 1))
        self.assertIsInstance(top.tree, native.TriangleBvh)
        origin = v3u.region_2d_to_origin_3d(self.region, self.rv, (452, 300))
        ray = v3u.region_2d_to_vector_3d(self.region, self.rv, (452, 300))
        self.assertIsNotNone(top.tree.ray_cast(origin, ray, 1e6))
        self.assertIn(top.key, self.keys('part', (452, 300)))
        self.assertEqual(self.keys('object', (452, 300)), [(box.name, 'Object', 0)])
        self.assertEqual(self.keys('part', (750, 550)), [])

    def occlusion_scene(self):
        front = self.ui.box('front')
        rear = self.ui.box('rear', low=(-.3, 0, -1.4), high=(.3, .6, -1))
        return front, rear, (rear.name, 'Edge', 4)

    def test_shaded_objects_parts_and_segments_obey_owner_visibility_policy(self):
        front, rear, edge = self.occlusion_scene()
        curve = self.ui.line('behind_curve', z=-2)
        self.assertIn(edge, self.keys('part'))
        self.space.shading.type = 'SOLID'
        keys = self.keys('part')
        self.assertIn((front.name, 'Face', 1), keys)
        self.assertNotIn(edge, keys)
        self.assertFalse(any(key[0] == rear.name for key in keys))
        self.assertNotIn((curve.name, 'Segment', 0), keys)
        self.assertEqual({key[0] for key in self.keys()}, {front.name})

    def test_shaded_edge_only_still_uses_face_occluders(self):
        _front, _rear, edge = self.occlusion_scene()
        self.assertIn(edge, self.keys('edge'))  # Non-vacuous wireframe control.
        self.space.shading.type = 'SOLID'
        self.assertNotIn(edge, self.keys('edge'),
                         'edge-only mode must collect faces for depth, without offering faces')

    def far_clip_ortho_box(self, clip_end):
        """FilletEdge's one-click scene: a 300..320 x 300..320 x 0..10 box, tilted Top."""
        from mathutils import Euler
        box = self.ui.box('far_clip', low=(300, 300, 0), high=(320, 320, 10))
        rotation = Euler((0.35, 0.25, 0.0)).to_quaternion().to_matrix().to_4x4()
        view = (Matrix.Translation((310, 310, 0)) @ rotation
                @ Matrix.Translation((0, 0, 60))).inverted()
        near, far, half = -clip_end / 2, clip_end / 2, 36.0
        projection = Matrix(((1 / half, 0, 0, 0), (0, 800 / 600 / half, 0, 0),
                             (0, 0, -2 / (far - near), -(far + near) / (far - near)),
                             (0, 0, 0, 1)))
        self.rv.view_matrix, self.rv.perspective_matrix = view, projection @ view
        self.space.shading.type = 'SOLID'
        return box

    def screen(self, point):
        q = v3u.location_3d_to_region_2d(self.region, self.rv, Vector(point))
        return (q.x, q.y)

    def test_shaded_face_centre_clicks_select_the_front_cube_in_perspective(self):
        """A click inside any visible face of any cube in a perspective grid picks the cube
        in front there. The face hit must be judged for occlusion along its own cursor ray:
        a re-projected second binary32 ray hit the same oblique face elsewhere, deeper, and
        the face hid itself -- clicks missed objects until they landed near an edge."""
        import math
        import numpy as np
        side, spacing, size = 6, 1.5, .8
        boxes = []
        for i in range(side * side):
            low = ((i % side) * spacing, (i // side) * spacing, 0.0)
            high = tuple(v + size for v in low)
            boxes.append((self.ui.box(f'Grid{i}', low, high).name, np.array(low), np.array(high)))
        centre = side * spacing / 2
        eye, target = Vector((centre - 8, -10, 12)), Vector((centre, centre, 0))
        rot = (target - eye).normalized().to_track_quat('-Z', 'Y').to_matrix().to_4x4()
        view = (Matrix.Translation(eye) @ rot).inverted()
        near, far, aspect = .01, 1000.0, 800 / 600
        f = 1 / math.tan(math.radians(25))
        projection = Matrix(((f / aspect, 0, 0, 0), (0, f, 0, 0),
                             (0, 0, (far + near) / (near - far), 2 * far * near / (near - far)),
                             (0, 0, -1, 0)))
        self.rv.view_matrix, self.rv.perspective_matrix = view, projection @ view
        self.rv.is_perspective, self.rv.view_perspective = True, 'PERSP'
        self.space.shading.type = 'SOLID'
        origin = np.array(eye, dtype=np.float64)

        def front(point):  # float64 slab test along eye -> point: the cube truly in front
            ray = np.asarray(point, dtype=np.float64) - origin
            best = None
            for name, lo, hi in boxes:
                with np.errstate(divide='ignore', invalid='ignore'):
                    t0, t1 = (lo - origin) / ray, (hi - origin) / ray
                enter = np.max(np.minimum(t0, t1))
                if enter <= np.min(np.maximum(t0, t1)) and (best is None or enter < best[0]):
                    best = (enter, name)
            return best[1]

        clicks, wrong = 0, []
        for name, lo, hi in boxes:
            x, y = lo[0], lo[1]
            for point in ((x + .4, y + .4, .8), (x + .4, y, .4), (x, y + .4, .4), (x + .15, y + .6, .8)):
                q = v3u.location_3d_to_region_2d(self.region, self.rv, Vector(point))
                if q is None or not (0 <= q.x < 800 and 0 <= q.y < 600):
                    continue
                clicks += 1
                got = picker.at(self.ui, None, self.space, self.region, q.x, q.y, mode='object')
                if not got or got[0].key[0] != front(point):
                    wrong.append((name, point, [c.key[0] for c in got[:2]]))
        self.assertGreater(clicks, 100)
        self.assertEqual(wrong, [], f'{len(wrong)} of {clicks} face clicks missed their cube')

    def test_shaded_edge_on_its_own_face_survives_a_far_ortho_near_plane(self):
        # MEASURED (gate25 attempt 9): the pane's deferred clip range left the ortho near
        # plane ~5e4 away; Blender's binary32 BVH then put the top face up to 19x the
        # depth tolerance in front of its own edge and the one-click pick was empty.
        box = self.far_clip_ortho_box(1e5)
        top = self.ui.parts[box.name]['edges'][4:8]
        culled = []
        for index, (a, b) in top:
            for t in (0.2, 0.35, 0.5, 0.65, 0.8):
                point = tuple(a[i] + (b[i] - a[i]) * t for i in range(3))
                xy = self.screen(point)
                if not (0 <= xy[0] < 800 and 0 <= xy[1] < 600):
                    continue
                if (box.name, 'Edge', index) not in self.keys('edge', xy):
                    culled.append((index, t))
        self.assertEqual(culled, [], 'top edges lie ON the visible top face')
        self.assertGreater(len(top), 0)

    def test_shaded_hidden_edge_stays_hidden_with_a_far_ortho_near_plane(self):
        box = self.far_clip_ortho_box(1e5)
        view = self.rv.view_matrix.inverted()
        direction = (view.to_3x3() @ Vector((0, 0, -1))).normalized()
        hidden = []
        for index, (a, b) in self.ui.parts[box.name]['edges'][0:4]:
            point = Vector(tuple((a[i] + b[i]) / 2 for i in range(3)))
            # Exact geometry: walk back up the view ray to the top face (z = 10).
            above = point - direction * (10 / -direction.z)
            if 301 < above.x < 319 and 301 < above.y < 319:
                hidden.append((index, self.screen(point)))
        self.assertTrue(hidden, 'the scene must contain a bottom edge behind the top face')
        for index, xy in hidden:
            self.space.shading.type = 'WIREFRAME'
            self.assertIn((box.name, 'Edge', index), self.keys('edge', xy))  # non-vacuous
            self.space.shading.type = 'SOLID'
            self.assertNotIn((box.name, 'Edge', index), self.keys('edge', xy))
        # A lid only 0.05 above the top face still hides the top edges: the binary32
        # slack (~6e-4 at this magnitude) is no general depth bias.
        self.ui.box('lid', low=(290, 290, 10.05), high=(330, 330, 10.1))
        for index, (a, b) in self.ui.parts[box.name]['edges'][4:8]:
            xy = self.screen(tuple((a[i] + b[i]) / 2 for i in range(3)))
            self.assertNotIn((box.name, 'Edge', index), self.keys('edge', xy))

    def test_native_distance_contract_keeps_default_world_points(self):
        lines = (((-.3, .02, 0.), (.3, .02, 0.)), ((.01, 0., 0.), (.01, 0., 0.)))
        args = (lines, self.rv.perspective_matrix, 800, 600, (400, 300))
        plain = native.nearest_projected_polylines(*args)
        measured = native.nearest_projected_polylines(*args, with_distances=True)
        self.assertIsNotNone(measured, native.backend_status())
        self.assertEqual(len(measured), 2)
        self.assertTrue(all(hit is not None and len(hit) == 2 for hit in measured))
        self.assertEqual(tuple(hit[0] for hit in measured), plain)
        for hit, distance in zip(measured, (6.0, 4.0)):
            self.assertAlmostEqual(hit[1], distance, places=5)

    @staticmethod
    def _signature(result):
        candidates, polylines, indices = result
        return ([(c.key, c.label, c.lines, c.triangles, c.points) for c in candidates],
                polylines, indices)

    def test_selection_only_depsgraph_update_reuses_candidates(self):
        for i in range(12):
            self.ui.box(f'sel{i}', low=(i * 1.5 - 9, -.4, -.4), high=(i * 1.5 - 8.2, .4, 0.0))
        self.ui.line('sel_line')
        self.ui._curve_dg = {'serial': 0, 'vis': 0, 'scene': 0, 'changed': {}}
        first = picker.collect(self.ui, 'object')
        dg = self.ui._curve_dg
        dg['serial'] += 1
        dg['scene'] = dg['serial']          # a click's selection change: the Scene only
        with patch.object(picker, '_candidate', wraps=picker._candidate) as built:
            second = picker.collect(self.ui, 'object')
        self.assertIs(second, first, 'a selection-only update must reuse the cached result')
        self.assertEqual(built.call_count, 0)

    def test_unrelated_edit_rebuilds_only_the_new_object(self):
        for i in range(12):
            self.ui.box(f'edit{i}', low=(i * 1.5 - 9, -.4, -.4), high=(i * 1.5 - 8.2, .4, 0.0))
        started = time.perf_counter()
        picker.collect(self.ui, 'part')
        cold = time.perf_counter() - started
        self.ui.key += 1                    # a recorded document change...
        self.ui.line('edit_added')          # ...that adds one unrelated object
        with patch.object(picker, '_candidate', wraps=picker._candidate) as built:
            started = time.perf_counter()
            warm = picker.collect(self.ui, 'part')
            warm_seconds = time.perf_counter() - started
        self.assertEqual(built.call_count, 1, 'only the added line may be rebuilt')
        self.assertLessEqual(warm_seconds, 0.5 * cold + 0.002,
                             f'warm {warm_seconds * 1e3:.2f} ms vs cold {cold * 1e3:.2f} ms')
        picker.clear()
        picker._objects.clear()
        self.assertEqual(self._signature(warm), self._signature(picker.collect(self.ui, 'part')))

    def reach_scene(self):
        boxes = [self.ui.box(f'reach{i}', low=(i * .22 - .95, -.4, -.4 - i * .05),
                             high=(i * .22 - .8, .4, 0.0 - i * .05)) for i in range(9)]
        self.ui.line('reach_line', y=.6)
        return boxes

    def culled_and_full(self, mode, xy):
        picker.clear()
        picker._objects.clear()
        with patch.object(picker, '_reached_solids', return_value=None):
            full = [c.key for c in self.hits(mode, xy)]
        picker.clear()
        picker._objects.clear()
        self.ui.extracted = []
        culled = [c.key for c in self.hits(mode, xy)]
        return culled, full

    def test_first_pick_extracts_only_solids_reaching_the_cursor_with_identical_hits(self):
        self.reach_scene()
        compared = 0
        for shading in ('WIREFRAME', 'SOLID'):
            self.space.shading.type = shading
            for mode in ('part', 'edge'):
                for x in range(0, 800, 9):
                    # inside, just outside each bound (within tolerance), and far outside
                    for y in (300, 135, 465, 100, 500):
                        culled, full = self.culled_and_full(mode, (x, y))
                        self.assertEqual(culled, full, f'{shading} {mode} at {(x, y)}')
                        compared += bool(full)
        self.assertGreater(compared, 100, 'the comparison must include real hits')
        self.space.shading.type = 'WIREFRAME'
        culled, _full = self.culled_and_full('part', (400, 300))   # on the middle box only
        asked = [names for names in self.ui.extracted if names is not None]
        self.assertTrue(asked and all(len(n) <= 2 for n in asked) and None not in self.ui.extracted,
                        f'only solids near the cursor are extracted ({self.ui.extracted})')
        self.assertTrue(culled, 'a pick on a solid still hits it')

    def test_reach_bounds_follow_a_moved_solid(self):
        box = self.ui.box('reach_moved', low=(-.9, -.4, -.4), high=(-.7, .4, 0.0))
        self.assertTrue(self.keys('part', (80, 300)))
        self.assertFalse(self.keys('part', (720, 300)))
        box.location.x += 1.6
        bpy.context.view_layer.update()
        parts = self.ui.parts[box.name]
        shift = lambda p: (p[0] + 1.6, p[1], p[2])
        self.ui.parts[box.name] = {
            'edges': [(i, tuple(shift(p) for p in pl)) for i, pl in parts['edges']],
            'faces': [(i, tuple(tuple(shift(p) for p in t) for t in ts)) for i, ts in parts['faces']],
            'vertices': [(i, shift(p)) for i, p in parts['vertices']]}
        self.ui.key += 1
        self.assertTrue(self.keys('part', (720, 300)), 'bounds follow the moved display')

    def _move_in_place(self, ob, dx):
        """What a Gumball commit does: the SAME live wrapper now holds moved geometry."""
        row = next(row for row in self.ui.rows if row[0] == ob.name)
        self.assertTrue(row[3].Transform(r3.Transform.Translation(r3.Vector3d(dx, 0, 0))))
        self.ui.key += 1
        return row[3]

    def test_curve_moved_in_place_is_picked_at_its_new_place(self):
        # #134: after a Gumball move the document row keeps its wrapper, so identity reuse
        # left the click candidates where the curve USED to be.
        curve = self.ui.line('moved')
        self.ui._curve_dg = {'serial': 1, 'vis': 0, 'scene': 0, 'changed': {}}
        self.assertEqual(self.keys(), [(curve.name, 'Object', 0)])
        self._move_in_place(curve, .5)                # +200 px
        dg = self.ui._curve_dg
        dg['serial'] += 1
        dg['changed'][curve.name] = dg['serial']    # the display-change notification
        self.assertEqual(self.keys(xy=(600, 300)), [(curve.name, 'Object', 0)],
                         'the moved curve must be picked where it is drawn now')
        self.assertEqual(self.keys(), [], 'nothing is left at the old place')

    def test_forget_drops_in_place_candidates_without_a_display_stamp(self):
        curve = self.ui.line('forgotten')
        self.assertEqual(self.keys(), [(curve.name, 'Object', 0)])
        self._move_in_place(curve, .5)
        picker.forget([curve.name.upper()])           # names are matched case-insensitively
        self.assertEqual(self.keys(xy=(600, 300)), [(curve.name, 'Object', 0)])
        self.assertEqual(self.keys(), [])

    def crossing(self, names, rect):
        return picker.rect_crossings(self.ui, self.region, self.rv, names, rect)

    def test_crossing_uses_drawn_faces_not_the_bounding_box(self):
        # #134: a solid/surface was crossing-selected whenever the rectangle met its
        # bounding box. Pixels: x = (X + 1) * 400, y = (Y + 1) * 300.
        frame = self.ui.frame('frame')
        name = frame.name
        self.assertEqual(self.crossing([name], (390, 290, 410, 310)), [],
                         'a rectangle in the empty hole touches nothing drawn')
        self.assertEqual(self.crossing([name], (550, 290, 570, 310)), [name],
                         'a rectangle across the outer edge touches it')
        # Inside the top bar, clear of every edge and both triangle diagonals (y=380 px at
        # x=400), so only the face-interior ray can establish the hit.
        self.assertEqual(self.crossing([name], (398, 392, 402, 396)), [name],
                         'a rectangle wholly inside a drawn face touches it')

    def test_crossing_keeps_names_without_display_evidence_in_order(self):
        frame = self.ui.frame('order_frame')
        curve = self.ui.line('order_curve', y=.9)
        names = ['PickTest_unknown', frame.name, curve.name]
        self.assertEqual(self.crossing(names, (390, 290, 410, 310)),
                         ['PickTest_unknown', curve.name])
        with patch.object(native, 'projected_curves_rect_query', return_value=None):
            self.assertEqual(self.crossing(names, (390, 290, 410, 310)), names,
                             'an unavailable native query keeps the broad-phase result')

    def test_cold_objects_and_locked_occluders_never_request_exact_parts(self):
        box = self.ui.box('cold')
        locked = self.ui.box('locked_cold', low=(-.4,-.4,.2), high=(.4,.4,.3))
        locked.hide_select = True
        self.space.shading.type = 'SOLID'
        with patch.object(self.ui, '_brep_parts_all', side_effect=AssertionError('exact cold rebuild')):
            self.assertEqual(self.keys(), [])
            locked.hide_viewport = True
            self.assertEqual(self.keys(), [(box.name, 'Object', 0)])
            with patch.object(picker, '_mesh_display', wraps=picker._mesh_display) as mesh:
                self.ui.key += 1
                self.ui.line('unrelated_cold', y=.9)
                self.keys()
                self.assertEqual(mesh.call_count, 0, 'unrelated edit reuses unchanged display buffers')

    def test_display_world_transform_and_buffer_revision_match_fresh(self):
        box = self.ui.box('display_move')
        self.ui._curve_dg = {'serial':0, 'vis':0, 'changed':{}}
        self.assertIn((box.name,'Object',0), self.keys())
        box.matrix_world = Matrix.Translation((1.2,0,0))
        self.assertNotIn((box.name,'Object',0), self.keys())
        self.assertIn((box.name,'Object',0), self.keys(xy=(780,300)))
        for vertex in box.data.vertices:
            vertex.co.x -= 1.2
        box.data.update()
        self.ui._curve_dg['changed'][box.name] = 1
        self.assertIn((box.name,'Object',0), self.keys())
        warm = picker.collect(self.ui,'object')
        picker.clear();picker._objects.clear()
        self.assertEqual(self._signature(warm), self._signature(picker.collect(self.ui,'object')))

    def test_cad_display_wires_hide_interior_tessellation_edges(self):
        box = self.ui.box('boundary')
        if not hasattr(box.data, 'narwhal_boundary_wires'):
            self.fail('qualification requires patched Blender CAD boundary-wire flag')
        # A welded closed display has no visible boundary wires in the renderer.
        box.data.narwhal_boundary_wires = True
        lines, triangles = picker._mesh_display(box)
        self.assertEqual(lines, [])
        self.assertEqual(len(triangles), 12, 'shaded surface/occlusion remains intact')

    def test_real_recipe_solid_object_pick_edit_undo_redo_without_topology(self):
        # Python orchestrates the actual SDK/Blender document lifecycle only.
        # Existing Rust queries and Blender BVHs still perform all hit math.
        if 'narwhal3d' not in sys.modules:
            pkg = ModuleType('narwhal3d'); pkg.__path__ = [str(ROOT)]
            sys.modules['narwhal3d'] = pkg
        from narwhal3d import bridge, kernel, ui
        from narwhal3d.model import NarwhalModel
        from narwhal3d.state import app_state
        from narwhal3d.kernel import occt_backend as occt
        bpy.data.batch_remove(list(bpy.data.objects))
        app_state.set_model(NarwhalModel())
        ctx = app_state.ctx
        ui._attach_curve_depsgraph_handler()
        self.addCleanup(ui._detach_curve_depsgraph_handler)
        profile = r3.Circle(r3.Point3d(0,0,0), .25).ToNurbsCurve()
        _, name = ctx.add_geometry(bridge.extrude_curve(profile,.3), 'LatencyExtrusion', 0)
        ctx.undo.clear()
        source = ctx.model.file.Objects.FindId(ctx.model.object_id_by_name(name)).Geometry
        exact = kernel.master_store_entry(source)
        self.assertIsNotNone(exact)
        self.space.shading.type = 'SOLID'
        def hits():
            return [c.key for c in picker.at(ui,None,self.space,self.region,400,300)]
        def assert_display_only(expected):
            with patch.object(ui,'_brep_parts_all', wraps=ui._brep_parts_all) as parts, \
                 patch.object(bridge,'subobject_parts', wraps=bridge.subobject_parts) as sub, \
                 patch.object(occt,'from_recipe', wraps=occt.from_recipe) as replay:
                keys = hits()
                self.assertEqual((name,'Object',0) in keys, expected)
                self.assertEqual((parts.call_count,sub.call_count,replay.call_count),
                                 (0,0,0), 'cold/warm ordinary picks must never construct exact geometry')
        with kernel.master_rollback() as masters:
            kernel.forget_masters()  # cold recipe-only picking, not a valid editing session
            try:
                self.assertIsNone(kernel.master_of(source))
                picker.clear();picker._objects.clear()
                assert_display_only(True)
                assert_display_only(True)
                self.assertIsNone(kernel.master_of(source), 'ordinary picking must leave masters cold')
            finally:
                masters.restore()
        self.assertEqual(kernel.master_store_entry(source), exact,
                         'edits resume with the original exact entry, generation and recipe')
        self.assertIsNotNone(kernel.master_of(source))
        ctx.begin_undo('unrelated line')
        ctx.add_geometry(bridge.make_line((2,2,0),(3,2,0)), 'LatencyLine', 0)
        ctx.end_undo()
        assert_display_only(True)
        for change in (ctx.undo_last,ctx.redo_last):
            change();assert_display_only(True)
        ctx.begin_undo('move exact source')
        ctx.note_change()
        source = ctx.model.file.Objects.FindId(ctx.model.object_id_by_name(name))
        moved = bridge.transform_geometry(source.Geometry, r3.Transform.Translation(1.5,0,0))
        ctx.model.replace_geometry(source.Attributes.Id,moved)
        ctx.rebuild_display()
        ctx.end_undo()
        assert_display_only(False)
        ctx.undo_last();assert_display_only(True)
        ctx.redo_last();assert_display_only(False)
        # Replacement is tested under the SAME name with a changed display buffer.
        ctx.undo_last()
        ctx.begin_undo('replace source')
        ctx.note_change()
        source = ctx.model.file.Objects.FindId(ctx.model.object_id_by_name(name))
        ctx.model.replace_geometry(source.Attributes.Id,bridge.make_box((1,1,0),(2,2,0),.3))
        ctx.rebuild_display();ctx.end_undo()
        assert_display_only(False)
        ctx.undo_last();assert_display_only(True)
        # Geometry/recipe bytes remain authoritative and untouched by selection.
        source = ctx.model.file.Objects.FindId(ctx.model.object_id_by_name(name)).Geometry
        before = source.Encode()
        assert_display_only(True)
        self.assertEqual(source.Encode(),before)
        with patch.object(bridge,'subobject_parts', wraps=bridge.subobject_parts) as exact:
            parts = picker.collect(ui,'part')[0]
            self.assertGreater(exact.call_count,0,'explicit subobject queries still request exact topology')
            self.assertTrue(any(c.key[0]==name and c.key[1]=='Face' for c in parts))

    def test_changed_parts_are_rebuilt_and_match_fresh(self):
        boxes = [self.ui.box(f'chg{i}', low=(i * 1.5 - 9, -.4, -.4), high=(i * 1.5 - 8.2, .4, 0.0))
                 for i in range(4)]
        before = picker.collect(self.ui, 'part')
        old = self.ui.parts[boxes[1].name]
        shift = lambda p: (p[0] + 3.0, p[1], p[2])  # noqa: E731
        self.ui.parts[boxes[1].name] = {
            'edges': [(i, tuple(shift(p) for p in pts)) for i, pts in old['edges']],
            'faces': [(i, tuple(tuple(shift(p) for p in t) for t in ts)) for i, ts in old['faces']],
            'vertices': [(i, shift(p)) for i, p in old['vertices']],
        }
        self.ui.key += 1
        after = picker.collect(self.ui, 'part')
        picker.clear()
        picker._objects.clear()
        fresh = picker.collect(self.ui, 'part')
        self.assertEqual(self._signature(after), self._signature(fresh))
        self.assertNotEqual(self._signature(after), self._signature(before))


def mutations():
    global picker, native
    original_picker, original_native = picker, native
    probes = [
        ('pick_candidates', "        if mode == 'object' or name in blocked:\n", "        if mode == 'object' or name in blocked:\n            ui._brep_parts_all()\n",
         'test_real_recipe_solid_object_pick_edit_undo_redo_without_topology'),
        ('pick_candidates', 'tuple(ob.matrix_world @ v.co)', 'tuple(v.co)',
         'test_display_world_transform_and_buffer_revision_match_fresh'),
        ('pick_candidates', "stamp = (display_keys[name], changed.get(name, 0))", "stamp = (display_keys[name], 0)",
         'test_display_world_transform_and_buffer_revision_match_fresh'),
        ('pick_candidates', "getattr(mesh, 'narwhal_boundary_wires', False):", 'False:',
         'test_cad_display_wires_hide_interior_tessellation_edges'),
        ('pick_candidates', "hasattr(point, 'X')", 'False',
         'test_component_samples_accept_native_point3d'),
        ('pick_candidates', 'blocked = ui._unpickable_names_cached()', 'blocked = set()',
         'test_hidden_locked_and_missing_display_objects_filtered_after_cache'),
        ('pick_candidates', 'and ui.bridge.display_visible(ob)', 'and True',
         'test_hidden_locked_and_missing_display_objects_filtered_after_cache'),
        ('pick_candidates', '    if triangles:\n        tree = TriangleBvh(vertices)',
                 '    if False:\n        tree = TriangleBvh(vertices)',
         'test_face_interior_uses_actual_bvh_not_boundary_distance'),
        ('pick_candidates', "spans.extend(t + (t[0],) for t in candidate.triangles)", 'pass',
         'test_edge_and_both_adjacent_faces_inside_aperture'),
        ('pick_candidates', "depth_tree = _cache['depth_tree'] if space.shading.type != 'WIREFRAME' else None",
         'depth_tree = None',
         'test_shaded_objects_parts_and_segments_obey_owner_visibility_policy'),
        ('native_selection', '(world, distance) if with_distances else world', 'world',
         'test_native_distance_contract_keeps_default_world_points'),
        ('pick_candidates', 'if parts and known is not None and known[0] is parts:',
         'if False:', 'test_unrelated_edit_rebuilds_only_the_new_object'),
        ('pick_candidates', '        measured = (None,) * len(lines)',
         '        measured = tuple((tuple(line[0]), 0.0) if len(line) else None for line in lines)',
         'test_declined_or_missing_core_never_measures_curves_in_python'),
        ('pick_candidates', 'if parts and known is not None and known[0] is parts:',
         'if known is not None:', 'test_changed_parts_are_rebuilt_and_match_fresh'),
        ('pick_candidates', "max(dg.get('changed', {}).values(), default=0)", "dg['serial']",
         'test_selection_only_depsgraph_update_reuses_candidates'),
        ('pick_candidates', 'known[0] is geom and known[2] == stamp', 'known[0] is geom',
         'test_curve_moved_in_place_is_picked_at_its_new_place'),
        ('pick_candidates', '        del _objects[key]', '        pass',
         'test_forget_drops_in_place_candidates_without_a_display_stamp'),
        ('pick_candidates', '            missed.add(name)', '            pass',
         'test_crossing_uses_drawn_faces_not_the_bounding_box'),
        ('pick_candidates', 'pad = REACH_PAD *', 'pad = -0.3 *',
         'test_first_pick_extracts_only_solids_reaching_the_cursor_with_identical_hits'),
        ('pick_candidates', 'rects, np.ones(len(lower), dtype=np.uint8), xy, tolerance, margin=0.0)',
         'rects, np.ones(len(lower), dtype=np.uint8), xy, 0.0, margin=0.0)',
         'test_first_pick_extracts_only_solids_reaching_the_cursor_with_identical_hits'),
        ('pick_candidates', "        if known is None or known[0] != key:", "        if known is None:",
         'test_reach_bounds_follow_a_moved_solid'),
        ('pick_candidates', "                            else ui._brep_parts_all(set(reached)))",
         "                            else ui._brep_parts_all())",
         'test_first_pick_extracts_only_solids_reaching_the_cursor_with_identical_hits'),
        # The Rust BVH is binary64, so an unclipped far-plane ray no longer misplaces
        # an edge's own face (the binary32 Blender BVH did); the occluder cast itself
        # is what must hold.
        ('pick_candidates', 'return depth_tree.ray_cast(start, direction, length), slack',
         'return None, slack',
         'test_shaded_hidden_edge_stays_hidden_with_a_far_ortho_near_plane'),
        ('pick_candidates', 'if depth > front_depth + max(1e-5 * max(1.0, abs(front_depth)), slack):',
         'if depth > front_depth + max(1e-5 * max(1.0, abs(front_depth)), 1.0):',
         'test_shaded_hidden_edge_stays_hidden_with_a_far_ortho_near_plane'),
        # test_shaded_face_centre_clicks_select_the_front_cube_in_perspective has no probe:
        # the binary32 re-projection error it caught cannot occur in the binary64 Rust
        # BVH, and no single-line source break of the current path turns it RED.
        ('pick_candidates', 'tree.ray_cast(origin, direction, limit) is None',
         'True', 'test_crossing_uses_drawn_faces_not_the_bounding_box'),
    ]
    controls = unittest.TestSuite(PickCandidateTests(test) for test in dict.fromkeys(
        probe[3] for probe in probes))
    baseline = unittest.TextTestRunner(verbosity=2).run(controls)
    if not baseline.wasSuccessful():
        raise AssertionError('Mutation controls must pass on unmodified source first')
    try:
        for module, old, new, test in probes:
            assert SOURCES[module].count(old) == 1, ('mutation anchor changed', old)
            changed = load(module, SOURCES[module].replace(old, new, 1))
            if module == 'pick_candidates':
                picker = changed
            else:
                native = changed
            output = io.StringIO()
            result = unittest.TextTestRunner(stream=output).run(PickCandidateTests(test))
            if result.wasSuccessful() or result.errors:
                raise AssertionError(f'{test}: expected assertion failure\n{output.getvalue()}')
            print('RED verified:', module, test)
            picker, native = original_picker, original_native
            PACKAGE.pick_candidates, PACKAGE.native_selection = picker, native
            sys.modules[picker.__name__], sys.modules[native.__name__] = picker, native
    finally:
        picker, native = original_picker, original_native
        PACKAGE.pick_candidates, PACKAGE.native_selection = picker, native
        sys.modules[picker.__name__], sys.modules[native.__name__] = picker, native


if __name__ == '__main__':
    # Fail explicitly instead of calling a silent fallback a native parity pass.
    if not native.available():
        raise RuntimeError('Existing Rust selection core required: ' + native.backend_status())
    if '--mutations' in sys.argv:
        mutations()
    result = unittest.TextTestRunner(verbosity=2).run(
        unittest.defaultTestLoader.loadTestsFromTestCase(PickCandidateTests))
    if not result.wasSuccessful():
        raise AssertionError('display candidate regressions failed; see assertions above')
