#!/usr/bin/env python3
"""Actual Blender/OCCT boundary tests. Pure policy/dependency tests live in Rust.
Run in an owned disposable Blender process with --python-exit-code 1.
"""
import sys
from pathlib import Path
sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'spike'))
import test_ai_workflow as base
from test_ai_primitives import ui_fixture
from unittest.mock import patch
from types import SimpleNamespace
import unittest
import tempfile
import bpy
import rhino3dm as r3
from narwhal3d import model, commands, ai_modeling, ai_workspace, kernel
DOC = 'modeling-owned-document'
LIBRARY = ROOT / 'native/automation_core/target/debug/libnarwhal_automation.so'


def step(id, action, publish=True, replace=None):
    return dict(id=id, name=id, action=action, publish=publish, replace=replace)


def transform(source, translation=(0, 0, 0), scale=(1, 1, 1)):
    return dict(op='transform', source=source, translation=translation, scale=scale,
                center=[0, 0, 0], rotation_degrees=0, axis=[0, 0, 1])


class ModelingHost(unittest.TestCase):
    def setUp(self):
        bpy.data.batch_remove(list(bpy.data.objects))
        self.m = model.NarwhalModel()
        self.ctx = commands.NarwhalContext(self.m)
        self.app = SimpleNamespace(model=self.m, ctx=self.ctx, active_command=None)
        self.ui = ui_fixture(self.app)
        self.ui.__enter__()
        self.addCleanup(self.ui.__exit__, None, None, None)
        self.ready = patch.object(ai_workspace.WorkspaceSnapshots, 'ready', lambda _: True)
        self.ready.start(); self.addCleanup(self.ready.stop)
        loader = base.ai._load_workflow_library
        self.loader = patch.object(base.ai, '_load_workflow_library', lambda path=None: loader(LIBRARY))
        self.loader.start(); self.addCleanup(self.loader.stop)
        self.state = base.ai.AssistantState(provider=base.ai.set_provider('openai_compatible', 'deterministic', credential_env='TEST_KEY'))
        self.w = base.ai.WorkflowSession(self.state, DOC, allow_reads=True, library_path=LIBRARY)
        self.addCleanup(self.w.close)
        self.call = 0

    def test_mcp_modeling_reader_preserves_validated_legacy_reads(self):
        from narwhal3d.automation_tools import ReadError
        reader=ai_modeling.ModelingReader(self.app,'test',DOC,lambda:None)
        self.addCleanup(reader.close)
        error=None
        try:
            reader.validate('narwhal.objects',{'offset':0,'limit':32})
        except ReadError as exc:
            error=str(exc)
        self.assertIsNone(error,'legacy read must use its qualified read schema, not modeling-only validation')
        with self.assertRaises(ReadError):
            reader.validate('narwhal.objects',{'offset':0,'limit':32,'shell':'forbidden'})
        self.assertEqual(reader.read('narwhal.objects',{'offset':0,'limit':32})['total_count'],0)

    def test_mcp_capabilities_reflect_observed_host_hooks(self):
        # Real ModelingReader consumer: the manifest must admit each gated
        # tool only from a hook this host actually observed (in this
        # background fixture: none), with the named blocker otherwise.
        reader=ai_modeling.ModelingReader(self.app,'test',DOC,lambda:None)
        self.addCleanup(reader.close)
        hooks=reader._host_hooks()
        if bpy.app.background:
            self.assertFalse(hooks['file_actions'])
        manifest=reader.read('narwhal.capabilities',{})
        self.assertEqual(manifest['reader_scope'],'modeling')
        self.assertTrue(manifest['local_review_required_for_modeling'])
        entries={e['name']:e for e in manifest['entries']}
        self.assertEqual(manifest['modeling_available'],hooks['modeling_review'])
        for name,field,blocker in (
                ('narwhal_model','modeling_review','host_modeling_review_hook_unavailable'),
                ('narwhal_export','export_destination','host_export_destination_hook_unavailable'),
                ('narwhal_save','file_actions','host_file_action_hook_unavailable'),
                ('narwhal_save_as','file_actions','host_file_action_hook_unavailable'),
                ('narwhal_open','file_actions','host_file_action_hook_unavailable'),
                ('narwhal_import','file_actions','host_file_action_hook_unavailable'),
                ('narwhal_capture_view','viewport_capture','host_viewport_capture_hook_unavailable'),
                ('narwhal_frame','frame_view','host_frame_view_hook_unavailable'),
                ('narwhal_view','frame_view','host_frame_view_hook_unavailable')):
            self.assertEqual(entries[name]['executable'],hooks[field],name)
            self.assertEqual(entries[name]['host_admitted'],hooks[field],name)
            if not hooks[field]:
                self.assertIn(blocker,entries[name]['blockers'],name)
        self.assertTrue(entries['narwhal_model']['requires_local_review'])
        self.assertTrue(entries['narwhal_capabilities']['executable'])

    @unittest.skipIf(bpy.app.background, "registration hook proof requires an owned GUI host")
    def test_real_bpy_operator_registration_controls_review_hook_without_invocation(self):
        self.assertFalse(bpy.app.background, "run this registration proof in an owned GUI host")
        invoked = []
        class NARWHAL_OT_ai_modeling_approval(bpy.types.Operator):
            bl_idname = "narwhal.ai_modeling_approval"
            bl_label = "Disposable registration probe"
            def execute(self, context):
                invoked.append(True)
                return {'FINISHED'}
        reader = object.__new__(ai_modeling.ModelingReader)
        reader._app = self.app
        self.assertTrue(hasattr(bpy.ops.narwhal, "ai_modeling_approval"))
        self.assertFalse(reader._host_hooks()['modeling_review'])
        bpy.utils.register_class(NARWHAL_OT_ai_modeling_approval)
        try:
            self.assertIsNotNone(bpy.ops.narwhal.ai_modeling_approval.get_rna_type())
            self.assertTrue(reader._host_hooks()['modeling_review'])
        finally:
            bpy.utils.unregister_class(NARWHAL_OT_ai_modeling_approval)
        self.assertTrue(hasattr(bpy.ops.narwhal, "ai_modeling_approval"))
        self.assertFalse(reader._host_hooks()['modeling_review'])
        self.assertEqual(invoked, [], "discovery must not execute the operator")

    def test_mcp_capabilities_reject_unregistered_dynamic_bpy_ops_wrapper(self):
        # Model Blender's real bpy.ops.__getattr__ semantics: accessing
        # bpy.ops.narwhal.ai_modeling_approval always yields a wrapper callable
        # even when the operator is not registered, so hasattr() alone is a
        # false positive. Removing registration must fail closed in the
        # consumer manifest without mocking _host_hooks.
        from types import SimpleNamespace
        from unittest.mock import patch

        registered = {'NARWHAL_OT_ai_modeling_approval': False}
        invoked = []

        class _DynamicOp:
            def __init__(self, rna_idname):
                self._rna_idname = rna_idname
            def __call__(self, *args, **kwargs):
                invoked.append((self._rna_idname, args, kwargs))
                return {'FINISHED'}
            def get_rna_type(self):
                if not registered.get(self._rna_idname):
                    raise KeyError(f"Operator {self._rna_idname} is not registered")
                return SimpleNamespace(identifier=self._rna_idname)

        class _DynamicSubMod:
            def __getattr__(self, name):
                return _DynamicOp(f"NARWHAL_OT_{name}")

        class _DynamicTypes:
            def __getattr__(self, name):
                if registered.get(name):
                    return type(name, (), {})
                raise AttributeError(name)

        fake_bpy = SimpleNamespace(
            app=SimpleNamespace(background=False),
            ops=SimpleNamespace(narwhal=_DynamicSubMod()),
            types=_DynamicTypes(),
        )
        # Confirm the fake faithfully exhibits Blender's hasattr trap.
        self.assertTrue(hasattr(fake_bpy.ops.narwhal, 'ai_modeling_approval'))

        reader = ai_modeling.ModelingReader(self.app, 'test', DOC, lambda: None)
        self.addCleanup(reader.close)

        with patch.dict(sys.modules, {'bpy': fake_bpy}):
            manifest_unreg = reader.read('narwhal.capabilities', {})
            entries_unreg = {e['name']: e for e in manifest_unreg['entries']}
            self.assertFalse(manifest_unreg['modeling_available'])
            self.assertFalse(entries_unreg['narwhal_model']['host_admitted'])
            self.assertFalse(entries_unreg['narwhal_model']['executable'])
            self.assertIn('host_modeling_review_hook_unavailable', entries_unreg['narwhal_model']['blockers'])

            # Now register the operator and verify admission flips to True without invoking it.
            registered['NARWHAL_OT_ai_modeling_approval'] = True
            manifest_reg = reader.read('narwhal.capabilities', {})
            entries_reg = {e['name']: e for e in manifest_reg['entries']}
            self.assertTrue(manifest_reg['modeling_available'])
            self.assertTrue(entries_reg['narwhal_model']['host_admitted'])
            self.assertTrue(entries_reg['narwhal_model']['executable'])
            self.assertEqual(invoked, [])

            # Unregistering again must fail closed immediately.
            registered['NARWHAL_OT_ai_modeling_approval'] = False
            manifest_after = reader.read('narwhal.capabilities', {})
            entries_after = {e['name']: e for e in manifest_after['entries']}
            self.assertFalse(manifest_after['modeling_available'])
            self.assertFalse(entries_after['narwhal_model']['host_admitted'])
            self.assertIn('host_modeling_review_hook_unavailable', entries_after['narwhal_model']['blockers'])
            self.assertEqual(invoked, [])
    def test_context_pack_both_consumers_return_bounded_native_pack(self):
        # #640 consumer wiring: the in-app read_tool_result route and the MCP
        # ModelingReader both gather trusted SDK reads for a selection-only
        # request and return the Rust builder's exact bounded pack. Provider
        # facts are rejected; no pack is built from caller-supplied facts.
        import json
        from narwhal3d.automation_tools import ReadError
        ids = []
        for i in range(4):
            rows = self.apply([step(f'cp{i}', dict(op='circle', center=[i * 10, 0, 0], radius=5))])
            ids.append(rows[0]['object_id'])
        # aidr: API12 object rows are larger than at #640's base (4 circles ~2.5 KB).
        selection = dict(object_ids=ids, read_kinds=['scalar'], budget_bytes=4096)

        def assert_exact_pack(pack, budget):
            self.assertEqual(pack['object_ids'], ids)
            self.assertEqual(len(pack['objects']), 4)
            self.assertEqual([o['object_id'] for o in pack['objects']], ids)
            encoded = json.dumps(pack, ensure_ascii=True, allow_nan=False,
                                 separators=(",", ":")).encode('ascii')
            self.assertEqual(len(encoded), pack['consumed_bytes'])
            self.assertLessEqual(len(encoded), budget)
            self.assertEqual(pack['budget_bytes'], budget)

        # In-app consumer: resolve_call yields the selection, gather+build
        # happens host-side in read_tool_result.
        assert_exact_pack(self.read_call('narwhal_context_pack', selection), 4096)

        # MCP consumer: ModelingReader returns the same bounded native pack.
        reader = ai_modeling.ModelingReader(self.app, 'test', DOC, lambda: None)
        self.addCleanup(reader.close)
        assert_exact_pack(reader.read('narwhal.context_pack', selection), 4096)

        # Forged provider facts never reach the builder on either surface.
        forged = dict(selection, scalar_facts={'name': 'forged'})
        with self.assertRaises(ReadError):
            reader.read('narwhal.context_pack', forged)
        with self.assertRaises(ReadError):
            reader.read('narwhal.context_pack', dict(selection, reads=[
                {'object_id': ids[0], 'scalar_facts': {'name': 'forged'}}]))

        # The shared Python consumer helper (MCP _read_context_pack and the
        # in-app read_tool_result both delegate to it) refuses forged facts
        # at native selection validation, before any trusted gathering.
        with self.assertRaises(ai_modeling.ContextPackRefused) as refused:
            ai_modeling.build_context_pack_with_workflow(self.w, reader._reader, self.app, forged)
        self.assertEqual(refused.exception.code, 'invalid_context_pack_arguments')

        # Curve detail is explicit (available or unavailable), never silent,
        # and the exact budget still holds at a larger budget.
        detail_pack = reader.read('narwhal.context_pack', dict(
            object_ids=ids[:1], read_kinds=['scalar', 'curve_detail'], budget_bytes=20000))
        self.assertIn(detail_pack['objects'][0]['detail']['status'], ('available', 'unavailable'))
        encoded = json.dumps(detail_pack, ensure_ascii=True, allow_nan=False,
                             separators=(",", ":")).encode('ascii')
        self.assertEqual(len(encoded), detail_pack['consumed_bytes'])
        self.assertLessEqual(len(encoded), 20000)

        # An unavailable selected object is reported explicitly (never
        # dropped or packed), with the exact budget still holding. The
        # selection itself is validated by the native validator before any
        # gathering: forged/duplicate/under-budget selections refuse there.
        missing = '11111111-1111-1111-1111-111111111111'
        gap_pack = reader.read('narwhal.context_pack', dict(
            object_ids=ids[:1] + [missing], read_kinds=['scalar'], budget_bytes=4096))
        self.assertEqual(gap_pack['object_ids'], ids[:1] + [missing])
        self.assertEqual(len(gap_pack['objects']), 1)
        self.assertEqual(len(gap_pack['unavailable']), 1)
        self.assertEqual(gap_pack['unavailable'][0]['object_id'], missing)
        self.assertIsInstance(gap_pack['unavailable'][0]['reason'], str)
        self.assertTrue(gap_pack['unavailable'][0]['reason'])
        encoded = json.dumps(gap_pack, ensure_ascii=True, allow_nan=False,
                             separators=(",", ":")).encode('ascii')
        self.assertEqual(len(encoded), gap_pack['consumed_bytes'])
        self.assertLessEqual(len(encoded), 4096)
        with self.assertRaises(ReadError):
            reader.read('narwhal.context_pack', dict(
                object_ids=[ids[0], ids[0]], budget_bytes=4096))
        with self.assertRaises(ReadError):
            reader.read('narwhal.context_pack', dict(
                object_ids=ids[:1], budget_bytes=10))

        # In-app consumer: a forged provider call is refused at conversation
        # acceptance, before read_tool_result can gather or build anything.
        self.call += 1
        prepared = self.w.prepare(DOC, user_text='Inspect the current curve')
        outcome = self.w.finish(base.send(prepared, base.payload(
            'openai_compatible', '', [(f'forge{self.call}', 'narwhal_context_pack', forged)])), DOC)
        self.assertNotEqual(outcome['status'], 'tool_calls', outcome)
        self.assertNotIn('pack', outcome)

    def stage(self, steps, continuation=False):
        self.call += 1
        prepared = self.w.prepare(DOC, user_text=None if continuation else getattr(self, 'prompt', 'Build the fixture'), continuation=continuation)
        batch = dict(label='Design', steps=steps)
        call_id = 'batch_' + str(self.call)
        result = self.w.finish(base.send(prepared, base.payload('openai_compatible', '', [(call_id, 'narwhal_model', batch)])), DOC)
        self.assertEqual(result['status'], 'tool_calls', result)
        descriptor = self.w.modeling_exchange('stage_modeling', DOC, owner=result['token'],
                    call_id=call_id, context=ai_modeling.context(self.app, DOC))
        return result['token'], descriptor

    def read_call(self,name,arguments,expect_error=False):
        from narwhal3d.automation_tools import ApplicationReader
        self.call+=1
        call_id='read_'+str(self.call)
        prepared=self.w.prepare(DOC,user_text='Inspect the current curve')
        outcome=self.w.finish(base.send(prepared,base.payload('openai_compatible','',[(call_id,name,arguments)])),DOC)
        self.assertEqual(outcome['status'],'tool_calls')
        result=self.w.read_tool_result(outcome['token'],call_id,ApplicationReader(self.app,'test'),DOC)
        self.w.record_results(outcome['token'],[result],DOC)
        self.assertEqual(result['is_error'],expect_error,result)
        return result['output']

    def apply(self, steps, continuation=False, review=False):
        if not review and self.call == 0:
            self.w.modeling_exchange('modeling_mode', DOC, mode='build')
        token, descriptor = self.stage(steps, continuation)
        if review:
            self.assertEqual(descriptor['status'], 'modeling_review_required')
            self.assertEqual(self.m.object_count(), 0)
            with self.assertRaises(base.ai.WorkflowUnavailable):
                ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
            self.w.modeling_exchange('decide_modeling', DOC, ticket=descriptor['ticket'],
                        current=ai_modeling.context(self.app, DOC), allow=True)
        result = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [result], DOC)
        self.assertFalse(result['is_error'], result)
        self.assertEqual(self.ctx.undo.current_serial, 0, 'modeling left an Undo record open')
        with self.assertRaises(base.ai.WorkflowUnavailable):
            ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        return result['output']['objects']

    def test_review_dependent_boolean_and_followup_stable_uuid_undo_roundtrip(self):
        rows = self.apply([
            step('profile', dict(op='circle', center=[0, 0, 0], radius=20), False),
            step('blank', dict(op='extrude', source='profile', distance=12, direction=[0, 0, 1], solid=True), False),
            step('hole', dict(op='cylinder', center=[0, 0, -1], radius=3, height=14), False),
            step('plate', dict(op='boolean', left='blank', right='hole', kind='difference')),
        ], review=True)
        self.assertEqual(self.m.object_count(), 1)
        self.assertTrue(rows[0]['airtight'])
        self.assertEqual(rows[0]['face_types'], {'CYLINDER': 2, 'PLANE': 2})
        self.assertAlmostEqual(rows[0]['volume'], 3.141592653589793 * (400 - 9) * 12, places=6)
        oid = rows[0]['object_id']
        # An actual second provider round edits the stable UUID, not a guessed name.
        self.w.modeling_exchange('modeling_mode', DOC, mode='build')
        rows = self.apply([step('move_plate', transform(oid, translation=(100, 0, 0)), replace=oid)], continuation=True)
        self.assertEqual(rows[0]['object_id'], oid)
        self.assertAlmostEqual(rows[0]['bounds'][0][0], 80, places=5)
        self.assertEqual(len(self.ctx.undo.undo_names()), 2)
        self.ctx.undo_last()
        self.assertAlmostEqual(ai_modeling.inspect_object(self.app, oid)['bounds'][0][0], -20, places=5)
        self.ctx.redo_last()
        self.assertAlmostEqual(ai_modeling.inspect_object(self.app, oid)['bounds'][0][0], 80, places=5)
        with tempfile.TemporaryDirectory(prefix='ai-modeling-') as folder:
            path = str(Path(folder) / 'design.3dm')
            self.assertTrue(self.m.save(path))
            kernel.forget_masters()
            reopened = model.NarwhalModel.load(path)
            facts = ai_modeling.inspect_geometry(reopened.file.Objects.FindId(oid).Geometry, .001)
            self.assertTrue(facts['airtight'])
            self.assertAlmostEqual(facts['bounds'][0][0], 80, places=5)

    def meridian_design(self, tilted=True):
        return dict(degree=3, controls=[[[r, h], 1] for r, h in
            [(5,-1),(7,-1),(7,1),(5,1),(3,1),(3,-1),(5,-1)]],
            knots=[0,0,0,1,1,1,2,2,2], axis_start=[12,20,30],
            axis_end=[13,21,31] if tilted else [12,20,31],
            start_degrees=0, end_degrees=360, solid=True)

    def check_meridian_host_result(self, result, design):
        import math
        from narwhal3d import bridge
        self.assertFalse(result['is_error'], result)
        self.assertEqual(result['output']['derivation']['specification'], design)
        row = next(row for row in result['output']['objects'] if row['step'] == 'revolved_vessel')
        oid = row['object_id']
        def exact(geom):
            facts = ai_modeling.inspect_geometry(geom, .001)
            self.assertTrue(facts['airtight'])
            print('MERIDIAN_EXACT', facts['face_types'], facts['volume'], design['axis_start'], flush=True)
            self.assertEqual(facts['face_types'], {'REVOLUTION': 1})
            self.assertAlmostEqual(facts['volume'], 48 * math.pi, places=5)
            master = kernel.master_of(geom)
            if master is None:
                master = bridge._occt().from_recipe(kernel.recipe_of(geom))
            # Independent Pappus control: two cubic spans enclose area24/5,
            # with radial centroid5, so volume is 2*pi*5*24/5 = 48*pi.
            center = bridge._occt().mass_properties(master)['volume_centroid']
            for a, b in zip(center, design['axis_start']):
                self.assertAlmostEqual(a, b, places=5)
            self.assertIsNone(kernel.honesty_problem(geom))
            self.assertIsNotNone(kernel.recipe_of(geom))
        exact(self.m.file.Objects.FindId(oid).Geometry)
        self.assertEqual(len(self.ctx.undo.undo_names()), 1)
        self.ctx.undo_last()
        self.assertEqual(self.m.object_count(), 0)
        self.ctx.redo_last()
        exact(self.m.file.Objects.FindId(oid).Geometry)
        profile = next(o.Geometry for o in self.m.file.Objects if isinstance(o.Geometry, r3.Curve))
        self.assertEqual(profile.Degree, 3)
        self.assertTrue(profile.IsClosed)
        for left, right in [(0,2),(1-1e-7,1+1e-7)]:
            a, b = profile.TangentAt(left), profile.TangentAt(right)
            self.assertGreater(a.X*b.X+a.Y*b.Y+a.Z*b.Z, 1-1e-10)
        with tempfile.TemporaryDirectory(prefix='meridian-design-') as folder:
            path = str(Path(folder) / 'vessel.3dm')
            self.assertTrue(self.m.save(path))
            kernel.forget_masters()
            reopened = model.NarwhalModel.load(path)
            exact(reopened.file.Objects.FindId(oid).Geometry)

    def negative_space(self, source_id, centers, mode='copy'):
        # Host-only SDK/Undo coverage: arithmetic and compiler policy stay in Rust.
        self.w.modeling_exchange("modeling_mode", DOC, mode="review")
        self.call += 1
        prepared = self.w.prepare(DOC, user_text='Cut explicitly dimensioned cylindrical holes')
        design = dict(label='Negative space', source_id=source_id, output_name='drilled',
                      output_mode=mode, cutters=[dict(kind='cylinder', center=center,
                      radius=1, height=12) for center in centers])
        call_id = 'negative_' + str(self.call)
        reply = self.w.finish(base.send(prepared, base.payload('openai_compatible', '',
                              [(call_id, 'narwhal_negative_space_design', design)])), DOC)
        self.assertEqual(reply['status'], 'tool_calls', reply)
        descriptor = self.w.modeling_exchange('stage_modeling', DOC, owner=reply['token'],
                         call_id=call_id, context=ai_modeling.context(self.app, DOC))
        self.assertEqual(descriptor['status'], 'modeling_review_required')
        self.w.modeling_exchange('decide_modeling', DOC, ticket=descriptor['ticket'],
                         current=ai_modeling.context(self.app, DOC), allow=True)
        result = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(reply['token'], [result], DOC)
        return result

    def _negative_space_exact_case(self, mode):
        import math
        source = self.apply([step('stock', dict(op='cylinder', center=[20, 0, 0],
                                     radius=10, height=10))])[0]['object_id']
        before = len(self.ctx.undo.undo_names())
        result = self.negative_space(source, [[17, 0, -1], [23, 0, -1]], mode)
        self.assertFalse(result['is_error'], result)
        row = result['output']['objects'][0]
        oid = row['object_id']
        self.assertEqual(oid == source, mode == 'replace')
        self.assertEqual(len(self.ctx.undo.undo_names()), before + 1)
        self.assertEqual(self.ctx.undo.current_serial, 0)
        self.assertEqual(self.m.object_count(), 2 if mode == 'copy' else 1)
        def exact(geom):
            facts = ai_modeling.inspect_geometry(geom, .001)
            self.assertTrue(facts['airtight'])
            self.assertEqual(facts['face_types'], {'CYLINDER': 3, 'PLANE': 2})
            self.assertAlmostEqual(facts['volume'], 980 * math.pi, places=6)
            self.assertIsNotNone(kernel.recipe_of(geom))
            self.assertIsNone(kernel.honesty_problem(geom))
        exact(self.m.file.Objects.FindId(oid).Geometry)
        self.ctx.undo_last()
        stock = ai_modeling.inspect_object(self.app, source)
        self.assertAlmostEqual(stock['volume'], 1000 * math.pi, places=6)
        self.assertEqual(self.m.file.Objects.FindId(oid) is None, mode == 'copy')
        self.ctx.redo_last()
        exact(self.m.file.Objects.FindId(oid).Geometry)
        with tempfile.TemporaryDirectory(prefix='negative-space-') as folder:
            path = str(Path(folder) / 'drilled.3dm')
            self.assertTrue(self.m.save(path))
            kernel.forget_masters()
            reopened = model.NarwhalModel.load(path)
            exact(reopened.file.Objects.FindId(oid).Geometry)

    def test_meridian_typed_provider_translated_tilted_smooth_solid_history_reload(self):
        design = self.meridian_design()
        prepared = self.w.prepare(DOC, user_text='Revolve this dimensioned smooth closed meridian')
        reply = self.w.finish(base.send(prepared, base.payload('openai_compatible', '',
            [('meridian_provider', 'narwhal_revolved_profile_design', design)])), DOC)
        self.assertEqual(reply['status'], 'tool_calls', reply)
        descriptor = self.w.modeling_exchange('stage_modeling', DOC, owner=reply['token'],
            call_id='meridian_provider', context=ai_modeling.context(self.app,DOC))
        self.assertEqual(descriptor['derivation']['specification'], design)
        self.assertEqual(descriptor['status'], 'modeling_review_required')
        self.assertEqual(self.m.object_count(), 0)
        with self.assertRaises(base.ai.WorkflowUnavailable):
            ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.w.modeling_exchange('decide_modeling',DOC,ticket=descriptor['ticket'],
            current=ai_modeling.context(self.app,DOC),allow=True)
        result=ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.w.record_results(reply['token'],[result],DOC)
        self.check_meridian_host_result(result,design)

    def test_meridian_mcp_real_reader_review_then_exact_translated_solid(self):
        from narwhal3d import ui
        design = self.meridian_design(tilted=False)
        reader=ai_modeling.ModelingReader(self.app,'test',DOC,lambda:None)
        self.addCleanup(reader.close)
        dialogs=[]
        ui._ai=dict(state=SimpleNamespace(status='connected'))
        ui.bpy=SimpleNamespace(ops=SimpleNamespace(narwhal=SimpleNamespace(
            ai_modeling_approval=lambda *args:dialogs.append(args))))
        out=reader.read('narwhal.revolved_profile_design',dict(request_id='meridian_mcp',design=design))
        self.assertEqual(out['status'],'awaiting_local_review',out)
        self.assertEqual(len(dialogs),1)
        self.assertEqual(self.m.object_count(),0)
        pending=ui._ai['modeling_pending']
        w,descriptor=pending['workflow'],pending['descriptor']
        self.assertEqual(descriptor['derivation']['specification'],design)
        w.modeling_exchange('decide_modeling',DOC,ticket=descriptor['ticket'],
            current=ai_modeling.context(self.app,DOC),allow=True)
        result=ai_modeling.publish(self.app,w,descriptor,DOC,lambda:None)
        self.check_meridian_host_result(result,design)

    def test_meridian_typed_reader_refuses_open_solid_and_unsupported_degree(self):
        from narwhal3d.automation_tools import ReadError
        reader=ai_modeling.ModelingReader(self.app,'test',DOC,lambda:None)
        self.addCleanup(reader.close)
        for defect in ('degree','open'):
            design=self.meridian_design()
            if defect == 'degree':
                design['degree']=2
            else:
                design['controls'][-1]=[[6,-1],1]
            with self.assertRaises(ReadError):
                reader.read('narwhal.revolved_profile_design',dict(request_id='invalid_'+defect,design=design))
            self.assertEqual(self.m.object_count(),0)
            self.assertEqual(len(self.ctx.undo.undo_names()),0)

    def test_negative_space_exact_copy_history_reload(self):
        self._negative_space_exact_case('copy')

    def test_negative_space_exact_replace_history_reload(self):
        self._negative_space_exact_case('replace')

    def test_negative_space_disjoint_cylinder_is_not_reported_as_hole(self):
        source = self.apply([step('stock', dict(op='cylinder', center=[20, 0, 0],
                                     radius=10, height=10))])[0]['object_id']
        before = len(self.ctx.undo.undo_names())
        snapshot = self.m.file.Encode()
        result = self.negative_space(source, [[100, 0, -1]])
        self.assertTrue(result['is_error'], result)
        self.assertEqual(result['output']['reason'], 'absent_subtraction_not_reported_as_hole')
        self.assertFalse(result['output']['applied'])
        self.assertEqual(len(self.ctx.undo.undo_names()), before)
        self.assertEqual(self.m.object_count(), 1)
        self.assertEqual(self.m.file.Encode(), snapshot)

    def test_negative_space_disjoint_first_cutter_cannot_hide_behind_later_hole(self):
        source = self.apply([step('stock', dict(op='cylinder', center=[20, 0, 0],
                                     radius=10, height=10))])[0]['object_id']
        before = len(self.ctx.undo.undo_names())
        snapshot = self.m.file.Encode()
        result = self.negative_space(source, [[100, 0, -1], [23, 0, -1]])
        self.assertTrue(result['is_error'], result)
        self.assertEqual(result['output']['reason'], 'absent_subtraction_not_reported_as_hole')
        self.assertFalse(result['output']['applied'])
        self.assertEqual(len(self.ctx.undo.undo_names()), before)
        self.assertEqual(self.m.object_count(), 1)
        self.assertEqual(self.m.file.Encode(), snapshot)

    def export_call(self,oid,format,chooser):
        from narwhal3d import filedialog
        self.call+=1
        call_id='export_'+str(self.call)
        prepared=self.w.prepare(DOC,user_text='Export this object to a new local destination')
        outcome=self.w.finish(base.send(prepared,base.payload('openai_compatible','',[(call_id,'narwhal_export',
            dict(object_ids=[oid],format=format))])),DOC)
        self.assertEqual(outcome['status'],'tool_calls',outcome)
        with patch.object(filedialog,'ask_save_path',side_effect=chooser):
            result=ai_modeling.export_with_local_destination(self.app,self.w,outcome['token'],call_id,DOC,lambda:None)
        self.w.record_results(outcome['token'],[result],DOC)
        return result

    def test_local_export_exact_files_no_overwrite_cancel_and_no_document_mutation(self):
        from narwhal3d import filedialog
        import json
        row=self.apply([step('part',dict(op='cylinder',center=[0,0,0],radius=3,height=12))])[0]
        oid=row['object_id']
        encoded=self.m.file.Encode()
        serial=self.ctx.undo.top_serial
        with tempfile.TemporaryDirectory(prefix='ai-local-export-') as folder:
            for format,suffix in [('step','.step'),('three_dm','.3dm')]:
                path=Path(folder)/('part'+suffix)
                result=self.export_call(oid,format,lambda *args:(filedialog.OK,str(path)))
                self.assertFalse(result['is_error'],result)
                self.assertTrue(result['output']['exported'])
                self.assertEqual(result['output']['file_bytes'],path.stat().st_size)
                self.assertNotIn(folder,json.dumps(result))
                if format=='step':
                    self.assertIn('CYLINDRICAL_SURFACE',path.read_text())
                else:
                    reopened=model.NarwhalModel.load(str(path))
                    self.assertEqual(reopened.object_count(),1)
                    facts=ai_modeling.inspect_geometry(reopened.file.Objects[0].Geometry,.001)
                    self.assertTrue(facts['airtight'])
                    self.assertAlmostEqual(facts['volume'],row['volume'],places=6)
            existing=Path(folder)/'existing.step'
            existing.write_text('private existing bytes')
            result=self.export_call(oid,'step',lambda *args:(filedialog.OK,str(existing)))
            self.assertTrue(result['is_error'])
            self.assertEqual(result['output']['outcome'],'existing_destination')
            self.assertEqual(existing.read_text(),'private existing bytes')
            result=self.export_call(oid,'step',lambda *args:(filedialog.CANCEL,None))
            self.assertTrue(result['is_error'])
            self.assertEqual(result['output']['outcome'],'declined')
            self.assertEqual(sorted(p.name for p in Path(folder).iterdir()),['existing.step','part.3dm','part.step'])
        self.assertEqual(self.m.file.Encode(),encoded)
        self.assertEqual(self.ctx.undo.top_serial,serial)

    def test_mcp_export_close_and_document_switch_prevent_late_file_writes(self):
        from narwhal3d import filedialog,ui
        self.apply([step('part',dict(op='sphere',center=[0,0,0],radius=3))])
        oid=str(self.m.file.Objects[0].Attributes.Id)
        args=dict(request_id='local_export',export=dict(object_ids=[oid],format='step'))
        with tempfile.TemporaryDirectory(prefix='ai-mcp-export-lifecycle-') as folder, \
                patch.object(ui,'_ai',{},create=True),patch.object(ui,'bpy',bpy,create=True), \
                patch.object(filedialog,'ask_save_path',return_value=(filedialog.OK,str(Path(folder)/'must-not-exist.step'))) as chooser:
            reader=ai_modeling.ModelingReader(self.app,'test',DOC,lambda:None)
            self.addCleanup(reader._workflow.close)
            self.assertEqual(reader.read('narwhal.export',args)['status'],'awaiting_local_destination')
            callback=reader._export_timer
            self.assertTrue(bpy.app.timers.is_registered(callback))
            reader.close()
            self.assertFalse(bpy.app.timers.is_registered(callback))
            callback()  # a late callback must also be harmless, not merely unregistered
            self.assertFalse(chooser.called)
            self.assertFalse(list(Path(folder).iterdir()))
            reader=ai_modeling.ModelingReader(self.app,'test',DOC,lambda:None)
            self.addCleanup(reader.close)
            self.assertEqual(reader.read('narwhal.export',args)['status'],'awaiting_local_destination')
            callback=reader._export_timer
            bpy.app.timers.unregister(callback)
            self.app.model=model.NarwhalModel()
            callback()
            result=reader.read('narwhal.export_result',dict(request_id='local_export'))
            self.assertEqual(result['status'],'finished')
            self.assertEqual(result['result']['output']['outcome'],'stale_context')
            self.assertFalse(chooser.called)
            self.assertFalse(list(Path(folder).iterdir()))

    def test_export_destination_race_cannot_clobber_a_new_external_file(self):
        from narwhal3d import filedialog,export_commands
        row=self.apply([step('part',dict(op='sphere',center=[0,0,0],radius=3))])[0]
        with tempfile.TemporaryDirectory(prefix='ai-export-race-') as folder:
            path=Path(folder)/'raced.step'
            original=export_commands.export_objects
            def concurrent_destination(*args,**kwargs):
                result=original(*args,**kwargs)
                path.write_text('created concurrently; must survive')
                return result
            with patch.object(export_commands,'export_objects',side_effect=concurrent_destination):
                result=self.export_call(row['object_id'],'step',lambda *args:(filedialog.OK,str(path)))
            self.assertTrue(result['is_error'])
            self.assertEqual(result['output']['outcome'],'existing_destination')
            self.assertEqual(path.read_text(),'created concurrently; must survive')
            self.assertEqual(list(Path(folder).iterdir()),[path],'private staging is removed without deleting the external file')

    def test_export_document_switch_during_local_picker_writes_nothing(self):
        from narwhal3d import filedialog
        row=self.apply([step('part',dict(op='sphere',center=[0,0,0],radius=3))])[0]
        with tempfile.TemporaryDirectory(prefix='ai-stale-export-') as folder:
            path=Path(folder)/'not-written.step'
            def choose(*args):
                self.app.model=model.NarwhalModel()
                return filedialog.OK,str(path)
            result=self.export_call(row['object_id'],'step',choose)
            self.assertEqual(result['output']['outcome'],'stale_context')
            self.assertFalse(path.exists())
            self.assertEqual(self.m.object_count(),1)

    def test_revolved_exact_solid_surface_and_followup_roundtrip(self):
        import math
        vertical=transform('profile')
        vertical.update(rotation_degrees=90,axis=[1,0,0])
        rows=self.apply([
            step('profile',dict(op='circle',center=[20,0,0],radius=3),False),
            step('vertical',vertical,False),
            step('ring',dict(op='revolve',source='vertical',axis_start=[0,0,0],axis_end=[0,0,1],
                             start_degrees=0,end_degrees=360,solid=True)),
            step('skin',dict(op='revolve',source='vertical',axis_start=[0,0,0],axis_end=[0,0,1],
                             start_degrees=45,end_degrees=135,solid=False)),
        ])
        ring,skin=rows
        self.assertEqual(self.m.object_count(),2)
        self.assertEqual(ring['face_types'],{'TORUS':1})
        self.assertTrue(ring['airtight'])
        self.assertAlmostEqual(ring['volume'],2*math.pi**2*20*9,places=6)
        self.assertFalse(skin['airtight'])
        self.assertEqual(skin['face_types'],{'TORUS':1})
        # The nonzero start angle must affect actual surface placement.
        self.assertLess(skin['bounds'][0][0],-10)
        self.assertGreater(skin['bounds'][0][1],10)
        oid=ring['object_id']
        moved=self.apply([step('move_ring',transform(oid,translation=(100,0,0)),replace=oid)],continuation=True)[0]
        self.assertEqual(moved['object_id'],oid)
        self.assertAlmostEqual(moved['bounds'][0][0],77,places=5)
        self.ctx.undo_last()
        self.assertAlmostEqual(ai_modeling.inspect_object(self.app,oid)['bounds'][0][0],-23,places=5)
        self.ctx.redo_last()
        with tempfile.TemporaryDirectory(prefix='ai-exact-revolve-') as folder:
            path=str(Path(folder)/'revolutions.3dm')
            self.assertTrue(self.m.save(path))
            kernel.forget_masters()
            reopened=model.NarwhalModel.load(path)
            facts=ai_modeling.inspect_geometry(reopened.file.Objects.FindId(oid).Geometry,.001)
            self.assertTrue(facts['airtight'])
            self.assertEqual(facts['face_types'],{'TORUS':1})
            self.assertAlmostEqual(facts['bounds'][0][0],77,places=5)
            self.assertAlmostEqual(facts['volume'],2*math.pi**2*20*9,places=6)

    def test_curve_construction_rejects_noncurve_sources_with_actionable_reason(self):
        self.w.modeling_exchange('modeling_mode',DOC,mode='build')
        for action in [dict(op='pipe',source='box',radius=2,cap=True),
                       dict(op='revolve',source='box',axis_start=[0,0,0],axis_end=[0,0,1],
                            start_degrees=0,end_degrees=360,solid=True)]:
            token,descriptor=self.stage([step('box',dict(op='box',origin=[10,0,0],size=[3,3,3]),False),step('result',action)])
            result=ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
            self.w.record_results(token,[result],DOC)
            self.assertTrue(result['is_error'])
            self.assertEqual(result['output']['reason'],'curve_source_required')
            self.assertEqual(self.m.object_count(),0)
            self.assertEqual(self.ctx.undo.current_serial,0)

    def test_partial_revolution_refuses_requested_solid_without_publication(self):
        self.w.modeling_exchange('modeling_mode',DOC,mode='build')
        vertical=transform('profile')
        vertical.update(rotation_degrees=90,axis=[1,0,0])
        token,descriptor=self.stage([
            step('profile',dict(op='circle',center=[20,0,0],radius=3),False),
            step('vertical',vertical,False),
            step('skin',dict(op='revolve',source='vertical',axis_start=[0,0,0],axis_end=[0,0,1],
                             start_degrees=0,end_degrees=90,solid=True)),
        ])
        result=ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.w.record_results(token,[result],DOC)
        self.assertTrue(result['is_error'])
        self.assertEqual(result['output']['reason'],'solid_validation_failed')
        self.assertEqual(self.m.object_count(),0)
        self.assertEqual(self.ctx.undo.current_serial,0)

    def test_closed_pipe_shell_is_not_reported_as_verified_solid(self):
        self.w.modeling_exchange('modeling_mode',DOC,mode='build')
        token,descriptor=self.stage([
            step('rail',dict(op='circle',center=[0,0,0],radius=20),False),
            step('ring',dict(op='pipe',source='rail',radius=3,cap=True)),
        ])
        result=ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.w.record_results(token,[result],DOC)
        self.assertTrue(result['is_error'])
        self.assertEqual(result['output']['reason'],'solid_validation_failed')
        self.assertEqual(self.m.object_count(),0)
        self.assertEqual(self.ctx.undo.current_serial,0)

    def test_exact_dependent_pipes_followup_undo_and_roundtrip(self):
        import math
        rows=self.apply([
            step('rail',dict(op='nurbs',degree=2,closed=False,
                points=[[20,0,0,1],[20*math.sqrt(.5),20*math.sqrt(.5),0,math.sqrt(.5)],[0,20,0,1]],
                knots=[0,0,1,1]),False),
            step('ring',dict(op='pipe',source='rail',radius=3,cap=True)),
            step('line',dict(op='curve',points=[[50,0,0],[50,0,10],[50,0,20],[50,0,30]],closed=False),False),
            step('tube',dict(op='pipe',source='line',radius=2,cap=True)),
        ])
        self.assertEqual(self.m.object_count(),2)
        ring,tube=rows
        self.assertEqual(ring['face_types'],{'TORUS':1,'PLANE':2})
        self.assertTrue(ring['airtight'])
        self.assertTrue(tube['airtight'])
        self.assertAlmostEqual(ring['volume'],.5*math.pi**2*20*9,places=6)
        self.assertAlmostEqual(tube['volume'],math.pi*4*30,places=6)
        oid=ring['object_id']
        moved=self.apply([step('move_ring',transform(oid,translation=(100,0,0)),replace=oid)],continuation=True)[0]
        self.assertEqual(moved['object_id'],oid)
        self.assertAlmostEqual(moved['bounds'][0][0],ring['bounds'][0][0]+100,places=5)
        self.ctx.undo_last()
        self.assertAlmostEqual(ai_modeling.inspect_object(self.app,oid)['bounds'][0][0],ring['bounds'][0][0],places=5)
        self.ctx.redo_last()
        with tempfile.TemporaryDirectory(prefix='ai-exact-pipe-') as folder:
            path=str(Path(folder)/'pipes.3dm')
            self.assertTrue(self.m.save(path))
            kernel.forget_masters()
            reopened=model.NarwhalModel.load(path)
            facts=ai_modeling.inspect_geometry(reopened.file.Objects.FindId(oid).Geometry,.001)
            self.assertTrue(facts['airtight'])
            self.assertEqual(facts['face_types'],{'TORUS':1,'PLANE':2})
            self.assertAlmostEqual(facts['bounds'][0][0],ring['bounds'][0][0]+100,places=5)
            self.assertAlmostEqual(facts['volume'],.5*math.pi**2*20*9,places=6)

    def test_smooth_outline_and_volumetric_composition(self):
        points = [[-55, 0, 0], [-43, 20, 0], [-12, 27, 0], [22, 18, 0], [42, 7, 0],
                  [58, 23, 0], [56, 1, 0], [62, -18, 0], [42, -7, 0],
                  [14, -17, 0], [5, -32, 0], [-7, -19, 0], [-35, -15, 0]]
        rows = self.apply([step('silhouette', dict(op='curve', points=points, closed=True)),
                           step('eye', dict(op='circle', center=[-37, 8, 0], radius=2))])
        self.assertEqual(self.m.object_count(), 2)
        self.assertEqual(rows[0]['degree'], 3)
        self.assertTrue(rows[0]['closed'] and rows[0]['planar'])
        outline = rows[0]['object_id']
        rows = self.apply([
            step('body_base', dict(op='sphere', center=[0, 0, 0], radius=1), False),
            step('body', transform('body_base', scale=(45, 18, 18))),
            step('tail_base', dict(op='sphere', center=[0, 0, 0], radius=1), False),
            step('tail_left', transform('tail_base', translation=(47, 11, 0), scale=(13, 17, 4))),
            step('tail_right', transform('tail_base', translation=(47, -11, 0), scale=(13, 17, 4))),
            step('fin', transform('tail_base', translation=(-8, -20, -3), scale=(7, 19, 3))),
        ], continuation=True)
        self.assertEqual(len(rows), 4)
        self.assertTrue(all(r['airtight'] and r['solid'] for r in rows))
        self.assertGreater(rows[0]['bounds'][1][0] - rows[0]['bounds'][0][0], 89.99)
        rows = self.apply([step('thick_outline', dict(op='extrude', source=outline, distance=12,
                            direction=[0, 0, 1], solid=True))], continuation=True)
        self.assertTrue(rows[0]['airtight'])
        self.assertAlmostEqual(rows[0]['bounds'][1][2] - rows[0]['bounds'][0][2], 12, places=5)

    def test_bevel_thickness_outline_and_loft_use_exact_existing_producers(self):
        rows = self.apply([
            step('blank', dict(op='box', origin=[0,0,0], size=[20,20,20]), False),
            step('rounded', dict(op='bevel', source='blank', size=2, chamfer=False)),
            step('profile', dict(op='circle', center=[40,0,0], radius=5), False),
            step('plate', dict(op='extrude', source='profile', distance=6, direction=[0,0,2], solid=True)),
            step('loft_a', dict(op='circle', center=[80,0,0], radius=4), False),
            step('loft_b', dict(op='circle', center=[80,0,8], radius=8), False),
            step('loft_c', dict(op='circle', center=[80,0,16], radius=4), False),
            step('skin', dict(op='loft', sections=['loft_a','loft_b','loft_c'])),
        ])
        self.assertEqual(rows[0]['face_types'], {'PLANE':6,'CYLINDER':12,'SPHERE':8})
        self.assertTrue(rows[0]['airtight']); self.assertFalse(rows[2]['solid'])
        oid = rows[1]['object_id']
        self.assertAlmostEqual(rows[1]['bounds'][1][2],6,places=5)
        rows = self.apply([step('thicker',dict(op='thickness',source=oid,distance=12),replace=oid),
                           step('outline',dict(op='outline',source='thicker'))],continuation=True)
        self.assertEqual(rows[0]['object_id'],oid)
        self.assertAlmostEqual(rows[0]['bounds'][1][2],12,places=5)
        self.assertTrue(rows[1]['closed'] and rows[1]['planar'])

    def test_selected_edge_bevel_four_vertical_box_edges_and_refusals(self):
        from narwhal3d.automation_tools import document_revision_token
        rows = self.apply([
            step('stock', dict(op='box', origin=[0, 0, 0], size=[10, 10, 10])),
        ])
        box_id = rows[0]['object_id']
        inspected = ai_modeling.inspect_object(self.app, box_id, include_edges=True)
        rev = inspected['revision_token']
        self.assertTrue(rev and rev == document_revision_token(self.app, box_id))
        self.assertEqual(inspected['edge_count'], 12)
        vertical = [
            dict(edge_index=e['edge_index'], source_revision=e['source_revision'])
            for e in inspected['edges']
            if abs(e['endpoints'][0][0] - e['endpoints'][1][0]) < 1e-6
            and abs(e['endpoints'][0][1] - e['endpoints'][1][1]) < 1e-6
            and abs(e['endpoints'][0][2] - e['endpoints'][1][2]) > 1.0
        ]
        self.assertEqual(len(vertical), 4)

        # Refused named cases never silently widen to all 12 edges.
        for bad_edges, expected_code in [
            ([], 'bevel_edges_empty'),
            ([vertical[0], vertical[0]], 'duplicate_bevel_edge'),
            ([dict(edge_index=13, source_revision=rev)], 'unknown_bevel_edge_index'),
            ([dict(edge_index=vertical[0]['edge_index'], source_revision='docobs:1:999:stale')],
             'stale_bevel_source_revision'),
        ]:
            bad_steps = [step('bad', dict(op='bevel', source=box_id, size=1.0,
                                           chamfer=False, edges=bad_edges), replace=box_id)]
            if expected_code in ('bevel_edges_empty', 'duplicate_bevel_edge'):
                self.call += 1
                prepared = self.w.prepare(DOC, user_text=None, continuation=True)
                outcome = self.w.finish(base.send(prepared, base.payload(
                    'openai_compatible', '', [(f'batch_{self.call}', 'narwhal_model',
                    dict(label='Design', steps=bad_steps))])), DOC)
                self.assertEqual(outcome['status'], 'failed')
                self.assertEqual(outcome['code'], expected_code)
            else:
                tok, desc = self.stage(bad_steps, continuation=True)
                res = ai_modeling.publish(self.app, self.w, desc, DOC, lambda: None)
                self.w.record_results(tok, [res], DOC)
                self.assertTrue(res['is_error'])
                self.assertEqual(res['output']['reason'], expected_code)

        # Filleting only the 4 vertical edges yields {PLANE: 6, CYLINDER: 4}, airtight, one Undo.
        filleted = self.apply([
            step('fillet4', dict(op='bevel', source=box_id, size=1.0,
                                 chamfer=False, edges=vertical), replace=box_id),
        ], continuation=True)
        self.assertEqual(filleted[0]['face_types'], {'PLANE': 6, 'CYLINDER': 4})
        self.assertTrue(filleted[0]['airtight'] and filleted[0]['solid'])
        self.assertEqual(filleted[0]['bevel_edges'], sorted(e['edge_index'] for e in vertical))
        saved_recipe = kernel.recipe_of(self.m.file.Objects.FindId(box_id).Geometry)
        self.assertEqual(saved_recipe['kind'], 'fillet')
        self.assertEqual(saved_recipe['edges'], sorted(e['edge_index'] for e in vertical))

        with tempfile.TemporaryDirectory(prefix='ai-selected-bevel-') as folder:
            path = str(Path(folder) / 'selected_bevel.3dm')
            self.assertTrue(self.m.save(path))
            kernel.forget_masters()
            reopened = model.NarwhalModel.load(path)
            facts = ai_modeling.inspect_geometry(reopened.file.Objects.FindId(box_id).Geometry, .001)
            self.assertEqual(facts['face_types'], {'PLANE': 6, 'CYLINDER': 4})
            self.assertTrue(facts['airtight'])
            self.assertEqual(facts['bevel_edges'], sorted(e['edge_index'] for e in vertical))

        # Single Undo restores original 6-plane box; Redo restores 4-edge fillet.
        self.ctx.undo_last()
        self.assertEqual(ai_modeling.inspect_object(self.app, box_id)['face_types'], {'PLANE': 6})
        self.ctx.redo_last()
        self.assertEqual(ai_modeling.inspect_object(self.app, box_id)['face_types'], {'PLANE': 6, 'CYLINDER': 4})

        # Chamfering 4 vertical edges of a fresh box yields {PLANE: 10}.
        box2 = self.apply([step('stock2', dict(op='box', origin=[20, 0, 0], size=[10, 10, 10]))], continuation=True)[0]['object_id']
        insp2 = ai_modeling.inspect_object(self.app, box2, include_edges=True)
        vert2 = [
            dict(edge_index=e['edge_index'], source_revision=e['source_revision'])
            for e in insp2['edges']
            if abs(e['endpoints'][0][0] - e['endpoints'][1][0]) < 1e-6
            and abs(e['endpoints'][0][1] - e['endpoints'][1][1]) < 1e-6
            and abs(e['endpoints'][0][2] - e['endpoints'][1][2]) > 1.0
        ]
        chamfered = self.apply([
            step('chamfer4', dict(op='bevel', source=box2, size=1.0,
                                  chamfer=True, edges=vert2), replace=box2),
        ], continuation=True)
        self.assertEqual(chamfered[0]['face_types'], {'PLANE': 10})
        self.assertTrue(chamfered[0]['airtight'] and chamfered[0]['solid'])

    def test_explicit_2d_rejects_relief_and_cancelled_preparation_publishes_nothing(self):
        self.prompt = 'Make an outline in 2D'
        self.w.modeling_exchange('modeling_mode', DOC, mode='build')
        token, descriptor = self.stage([step('solid',dict(op='sphere',center=[0,0,0],radius=4))])
        self.assertTrue(descriptor['require_planar'])
        result = ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.assertTrue(result['is_error'])
        self.assertEqual(result['output']['reason'],'request_requires_planar_2d_geometry_not_relief_solids')
        self.assertEqual(self.m.object_count(),0); self.assertFalse(self.ctx.undo.can_undo)
        self.w.record_results(token,[result],DOC)
        token, descriptor = self.stage([step('circle',dict(op='circle',center=[0,0,0],radius=4))],True)
        job = ai_modeling.publish_steps(self.app,self.w,descriptor,DOC,lambda:None)
        self.assertEqual(next(job)['phase'],'preparing')
        job.close(); self.w.invalidate()
        self.assertEqual(self.m.object_count(),0); self.assertFalse(self.ctx.undo.can_undo)

    def test_document_switch_callback_rolls_back_only_ai_allocations(self):
        from narwhal3d import bridge, selection_state
        self.w.modeling_exchange('modeling_mode', DOC, mode='build')
        token, descriptor = self.stage([step('first',dict(op='box',origin=[0,0,0],size=[4,4,4])),
                                         step('second',dict(op='box',origin=[10,0,0],size=[4,4,4]))])
        other = model.NarwhalModel()
        other_ctx = commands.NarwhalContext(other)
        calls = []
        def change_document():
            calls.append(True)
            if len(calls) == 2:
                self.app.model, self.app.ctx = other, other_ctx
                other_ctx.undo.begin('External other-document edit')
                other_ctx.add_geometry(bridge.make_sphere([100,0,0],2), 'External')
                other_ctx.undo.end()
        self.m.before_change = change_document
        result = ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.assertTrue(result['is_error'])
        self.assertEqual(self.m.object_count(),0,'AI geometry stranded in old document')
        self.assertEqual(other.object_count(),1,'external document was changed by rollback')
        self.assertEqual(len(bpy.data.objects),1,'AI display allocations leaked or external display was removed')
        self.assertEqual(self.ctx.counters,{})
        self.assertFalse(self.ctx.undo.can_undo,'failed batch retained an Undo record')
        self.assertTrue(other_ctx.undo.can_undo,'external Undo record was discarded')
        self.assertEqual(selection_state.last_created(self.m),[])

    def test_backing_file_switch_is_guarded_before_sdk_insertion(self):
        from narwhal3d import bridge
        self.w.modeling_exchange('modeling_mode', DOC, mode='build')
        token, descriptor = self.stage([step('first',dict(op='box',origin=[0,0,0],size=[4,4,4])),
                                         step('second',dict(op='box',origin=[10,0,0],size=[4,4,4]))])
        original_file = self.m.file
        other = model.NarwhalModel()
        other_ctx = commands.NarwhalContext(other)
        other_ctx.undo.begin('External other-document edit')
        other_ctx.add_geometry(bridge.make_sphere([100,0,0],2),'External')
        other_ctx.undo.end()
        import rhino3dm as r3
        replacement_file = r3.File3dm.Decode(other.file.Encode())
        calls = []
        def change_backing_file():
            calls.append(True)
            if len(calls) == 2:
                attrs = r3.ObjectAttributes()
                attrs.Name = 'ExternalOld'
                original_file.Objects.Add(r3.Point(r3.Point3d(123,0,0)), attrs)
                self.m.file = replacement_file
        self.m.before_change = change_backing_file
        result = ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.assertTrue(result['is_error'])
        self.assertEqual(len(original_file.Objects),1,'rollback discarded an unrelated old-file edit')
        self.assertEqual(original_file.Objects[0].Attributes.Name,'ExternalOld')
        self.assertIs(self.m.file,replacement_file,'regression input never switched backing files')
        self.assertEqual(len(replacement_file.Objects),1,'SDK inserted an AI object into the replacement file')
        self.assertEqual(len(bpy.data.objects),1)
        self.assertFalse(self.ctx.undo.can_undo)
        self.assertTrue(other_ctx.undo.can_undo)

    def test_open_loft_is_not_misrepresented_as_a_solid_boolean_operand(self):
        self.w.modeling_exchange('modeling_mode',DOC,mode='build')
        token,descriptor=self.stage([
            step('a',dict(op='circle',center=[0,0,0],radius=10),False),
            step('b',dict(op='circle',center=[0,0,20],radius=10),False),
            step('skin',dict(op='loft',sections=['a','b']),False),
            step('box',dict(op='box',origin=[-20,-20,-1],size=[40,40,30]),False),
            step('bad_solid',dict(op='boolean',kind='difference',left='box',right='skin'))])
        result=ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.w.record_results(token,[result],DOC)
        self.assertTrue(result['is_error'])
        self.assertEqual(result['output']['reason'],'boolean_requires_airtight_solids')
        self.assertEqual(self.m.object_count(),0)
        self.assertEqual(self.ctx.undo.current_serial,0)

    def test_dense_curve_shape_can_be_studied_remade_and_compared_without_rebuild(self):
        action=dict(op='nurbs',degree=3,closed=False,
            points=[[0,0,0,1],[0,30,0,1],[30,30,0,1],[30,-20,0,1],[60,-20,0,1],[60,0,0,1]],
            knots=[0,0,0,1,2,3,3,3])
        source=self.apply([step('source',action)])[0]['object_id']
        dense=self.m.file.Objects.FindId(source).Geometry.Duplicate()
        for i in range(1,91):
            self.assertTrue(dense.Knots.InsertKnot(3*i/91,1))
        self.ctx.undo.begin('Owned exact knot-refined source fixture')
        self.ctx.note_change()
        self.assertTrue(self.m.replace_geometry(source,dense))
        self.ctx.undo.end()
        self.ctx.rebuild_display()
        self.assertFalse(ai_modeling.inspect_object(self.app,source)['nurbs']['available'])
        encoded=self.m.file.Encode()
        sampled=self.read_call('narwhal_curve_samples',dict(object_id=source,sample_count=24,from_fraction=0,to_fraction=1))
        self.assertEqual(sampled['control_point_count'],96)
        self.assertEqual(sampled['samples'][0][1],[0,0,0])
        self.assertEqual(sampled['samples'][-1][1],[60,0,0])
        self.assertEqual(self.m.file.Encode(),encoded)
        candidate=self.apply([step('new_authored_structure',action)])[0]['object_id']
        comparison=self.read_call('narwhal_compare_curves',dict(left=source,right=candidate,sample_count=24))
        self.assertEqual(comparison['control_point_counts'],[96,6])
        self.assertLess(comparison['maximum_sampled_distance'],1e-6)
        self.assertFalse(comparison['certified_global_maximum'])
        # A visibly wrong newly-authored candidate must not compare as a perfect fit.
        changed=dict(action,points=[[p[0],p[1]+5,p[2],p[3]] for p in action['points']])
        self.apply([step('wrong_shape',changed,replace=candidate)])
        comparison=self.read_call('narwhal_compare_curves',dict(left=source,right=candidate,sample_count=24))
        self.assertGreater(comparison['maximum_sampled_distance'],4.9)
        self.read_call('narwhal_curve_samples',dict(object_id='00000000-0000-0000-0000-000000000001',sample_count=24,from_fraction=0,to_fraction=1),expect_error=True)

    def test_exact_nurbs_inspection_reconstruction_and_control_point_edit(self):
        import math
        rows = self.apply([step('source',dict(op='circle',center=[0,0,0],radius=10))])
        source = rows[0]['object_id']
        data = rows[0]['nurbs']
        self.assertTrue(data['available'])
        self.assertEqual(data['degree'],2)
        action = {key:data[key] for key in ('degree','points','knots','closed')}
        action['op'] = 'nurbs'
        rows = self.apply([step('reconstructed',action,False),
            step('proof',dict(op='extrude',source='reconstructed',direction=[0,0,1],distance=5,solid=True))])
        self.assertTrue(rows[0]['airtight'])
        self.assertAlmostEqual(rows[0]['volume'],math.pi*100*5,places=6)
        action = dict(action,points=[[p[0]*2,p[1],p[2],p[3]] for p in data['points']])
        rows = self.apply([step('edited_outline',action,replace=source)])
        self.assertEqual(rows[0]['object_id'],source)
        self.assertTrue(rows[0]['profile_usable_for_solid'])
        self.assertAlmostEqual(rows[0]['bounds'][1][0]-rows[0]['bounds'][0][0],40,places=6)
        self.ctx.undo_last()
        self.assertAlmostEqual(ai_modeling.inspect_object(self.app,source)['bounds'][1][0],10,places=6)

    def test_explicit_2d_refuses_closed_crossing_profile_then_accepts_usable_outline(self):
        self.prompt = 'Make a smooth closed outline in 2D'
        self.w.modeling_exchange('modeling_mode', DOC, mode='build')
        points = [[-10,-10,0],[10,10,0],[-10,10,0],[10,-10,0]]
        token, descriptor = self.stage([step('outline',dict(op='curve',points=points,closed=True))])
        result = ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.w.record_results(token,[result],DOC)
        self.assertTrue(result['is_error'],result)
        self.assertEqual(result['output']['reason'],'modeling_planar_profile_unverified')
        self.assertEqual(self.m.object_count(),0)
        self.assertEqual(self.ctx.undo.current_serial,0)
        rows = self.apply([step('usable',dict(op='curve',points=[[-10,-10,0],[10,-10,0],[10,10,0],[-10,10,0]],closed=True))])
        self.assertTrue(rows[0]['profile_usable_for_solid'])
        self.assertFalse(rows[0]['solid'])

    def test_attribute_edits_preserve_uuid_exact_geometry_undo_and_save(self):
        import rhino3dm as r3
        rows = self.apply([step('detail',dict(op='sphere',center=[10,0,0],radius=3))])
        oid = rows[0]['object_id']
        original = ai_modeling.inspect_object(self.app, oid)
        self.ctx.undo.begin('Owned layer fixture')
        layer_index = self.m.add_layer('Details')
        self.ctx.undo.end()
        layer = str(self.m.file.Layers[layer_index].Id)
        action = dict(op='attributes',source=oid,name='Blue eye',layer_id=layer,color=[20,40,180],visible=False)
        rows = self.apply([step('style',action,replace=oid)])
        facts = rows[0]
        self.assertEqual(facts['object_id'],oid)
        self.assertEqual(facts['name'],'Blue eye')
        self.assertEqual(facts['attributes']['color'],[20,40,180,255])
        self.assertEqual(facts['attributes']['layer_id'],layer)
        self.assertFalse(facts['attributes']['visible'])
        self.assertAlmostEqual(facts['volume'],original['volume'])
        self.assertEqual(self.m.object_count(),1)
        self.ctx.undo_last()
        undone = ai_modeling.inspect_object(self.app,oid)
        self.assertEqual(undone['name'],original['name'])
        self.assertEqual(undone['attributes'],original['attributes'])
        self.ctx.redo_last()
        self.assertEqual(ai_modeling.inspect_object(self.app,oid)['attributes'],facts['attributes'])
        with tempfile.TemporaryDirectory(prefix='ai-attributes-') as folder:
            path = str(Path(folder)/'styled.3dm')
            self.assertTrue(self.m.save(path))
            reopened = model.NarwhalModel.load(path)
            obj = reopened.file.Objects.FindId(oid)
            self.assertEqual(obj.Attributes.Name,'Blue eye')
            self.assertEqual(obj.Attributes.ColorSource,r3.ObjectColorSource.ColorFromObject)
            self.assertEqual(list(obj.Attributes.ObjectColor),[20,40,180,255])
            self.assertFalse(obj.Attributes.Visible)
            self.assertTrue(ai_modeling.inspect_geometry(obj.Geometry,.001)['airtight'])

    def test_attribute_rollback_preserves_original_and_unrelated_callback_edit(self):
        rows = self.apply([step('detail',dict(op='sphere',center=[0,0,0],radius=3))])
        oid = rows[0]['object_id']
        before = ai_modeling.inspect_object(self.app,oid)
        action = dict(op='attributes',source=oid,name='Changed',color=[1,2,3],visible=False,layer_id=None)
        token, descriptor = self.stage([step('style',action,replace=oid)])
        rebuild = self.ctx.rebuild_display
        calls = []
        def fail_once():
            if not calls:
                calls.append(True)
                self.m.file.Objects.FindId(oid).Attributes.Name = 'External name'
                raise RuntimeError('owned publication failure')
            return rebuild()
        with patch.object(self.ctx,'rebuild_display',fail_once):
            result = ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.w.record_results(token,[result],DOC)
        self.assertTrue(result['is_error'])
        restored = ai_modeling.inspect_object(self.app,oid)
        self.assertEqual(restored['name'],'External name')
        self.assertEqual(restored['attributes'],before['attributes'])
        self.assertAlmostEqual(restored['volume'],before['volume'])

    def assert_box_display(self, oid, minimum_x):
        # Actual Blender display bounds, not a mocked rebuild or receipt.
        from mathutils import Vector
        obj = self.m.file.Objects.FindId(oid)
        self.assertIsNotNone(obj)
        display = bpy.data.objects.get(obj.Attributes.Name)
        self.assertIsNotNone(display)
        bpy.context.view_layer.update()
        self.assertAlmostEqual(min((display.matrix_world @ Vector(p)).x for p in display.bound_box), minimum_x, places=5)
        self.assertAlmostEqual(ai_modeling.inspect_object(self.app,oid)['bounds'][0][0], minimum_x, places=5)

    def failed_replacement(self, fault, external=False):
        import rhino3dm as r3
        row = self.apply([step('original',dict(op='box',origin=[0,0,0],size=[4,4,4]))])[0]
        oid = row['object_id']
        # Retain a real Redo branch as well as Undo before the failed transaction.
        self.apply([step('spare',dict(op='box',origin=[20,0,0],size=[2,2,2]))])
        self.ctx.undo_last()
        obj = self.m.file.Objects.FindId(oid)
        obj.Attributes.SetUserString('private_attribute','preserve me')
        before_facts = ai_modeling.inspect_object(self.app,oid)
        before_strings = obj.Geometry.GetUserStrings()
        # openNURBS archive bytes include userdata copy bookkeeping, so copies
        # are not byte-identical. Compare exact facts/recipe and SDK attributes.
        fields = self.m._SNAPSHOT_ATTRS + ('Id','PlotColor','PlotColorSource','PlotWeight',
            'PlotWeightSource','LinetypeIndex','LinetypeSource','DisplayOrder','WireDensity',
            'Url','ViewportId','CastsShadows','ReceivesShadows','ObjectDecoration','ActiveSpace')
        before_attrs = {field:getattr(obj.Attributes,field) for field in fields}
        before_attr_strings = obj.Attributes.GetUserStrings()
        before_groups = obj.Attributes.GetGroupList2()
        original_batch = obj.Geometry.GetUserString('NarwhalAI.Batch')
        history = (self.ctx.undo.undo_names(),self.ctx.undo.redo_names(),self.ctx.undo.top_serial)
        token, descriptor = self.stage([step('moved',transform(oid,translation=[30,0,0]),replace=oid)])
        table_type = type(self.m.file.Objects)
        method = 'Delete' if fault == 'delete' else 'Add'
        original = getattr(table_type,method)
        hits = []
        def fail_once(table,*args):
            target = (str(args[0]) == oid if method == 'Delete' else
                      str(args[1].Id) == oid and args[0].GetUserString('NarwhalAI.Batch') != original_batch)
            if target and not hits:
                hits.append(True)
                if method == 'Add':
                    self.assertIsNone(table.FindId(oid),'fault must occur AFTER deletion')
                if external:
                    self.m.file.Strings['callback'] = 'unrelated edit survives'
                if fault == 'wrong_uuid':
                    attrs = r3.ObjectAttributes()
                    attrs.Name = args[1].Name
                    return original(table,args[0],attrs)
                raise RuntimeError('owned SDK fault')
            return original(table,*args)
        with patch.object(table_type,method,fail_once):
            result = ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.assertEqual(hits,[True])
        self.assertTrue(result['is_error'],result)
        restored = self.m.file.Objects.FindId(oid)
        self.assertIsNotNone(restored,'failed Delete+Add lost original UUID')
        self.assertEqual(ai_modeling.inspect_object(self.app,oid),before_facts)
        self.assertEqual(restored.Geometry.GetUserStrings(),before_strings)
        self.assertEqual({field:getattr(restored.Attributes,field) for field in fields},before_attrs)
        self.assertEqual(restored.Attributes.GetUserStrings(),before_attr_strings)
        self.assertEqual(restored.Attributes.GetGroupList2(),before_groups)
        self.assertEqual(self.m.object_count(),1,'failed add left a duplicate/wrong UUID')
        self.assert_box_display(oid,0)
        self.assertEqual(len(bpy.data.objects),1)
        self.assertEqual(self.ctx.undo.current_serial,0)
        if external:
            self.assertEqual(self.m.file.Strings['callback'],'unrelated edit survives')
            self.assertIsNone(result['output']['applied'])
            self.assertFalse(result['output']['rollback_confirmed'])
            self.assertEqual(self.ctx.undo.undo_names()[:-1],history[0])
        else:
            self.assertIs(result['output']['applied'],False)
            self.assertTrue(result['output']['rollback_confirmed'])
            self.assertEqual((self.ctx.undo.undo_names(),self.ctx.undo.redo_names(),self.ctx.undo.top_serial),history)
            self.ctx.redo_last()
            self.assertEqual(self.m.object_count(),2,'failed attempt destroyed existing Redo')
        self.w.record_results(token,[result],DOC)

    def test_failed_add_after_delete_restores_uuid_attributes_display_and_history(self):
        self.failed_replacement('add')

    def test_failed_delete_preserves_original_and_history(self):
        self.failed_replacement('delete')

    def test_wrong_uuid_add_restores_original_and_removes_owned_stray(self):
        self.failed_replacement('wrong_uuid')

    def test_failed_add_preserves_unrelated_callback_edit(self):
        self.failed_replacement('add',external=True)

    def later_callback_edit(self, delete):
        from narwhal3d import bridge
        row = self.apply([step('original',dict(op='box',origin=[0,0,0],size=[4,4,4]))])[0]
        oid = row['object_id']
        token, descriptor = self.stage([step('moved',transform(oid,translation=[30,0,0]),replace=oid)])
        rebuild = self.ctx.rebuild_display
        calls = []
        def fail_once():
            if not calls:
                calls.append(True)
                attrs = self.m.file.Objects.FindId(oid).Attributes
                self.m.file.Objects.Delete(oid)
                if not delete:
                    self.m.file.Objects.Add(bridge.make_box((80,0,0),(84,4,0),4),attrs)
                raise RuntimeError('external callback changed target')
            return rebuild()
        with patch.object(self.ctx,'rebuild_display',fail_once):
            result = ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.assertTrue(result['is_error'])
        self.assertFalse(result['output']['rollback_confirmed'])
        self.assertIsNone(result['output']['applied'])
        if delete:
            self.assertIsNone(self.m.file.Objects.FindId(oid),'rollback resurrected an externally deleted target')
            self.assertEqual(len(bpy.data.objects),0)
        else:
            self.assert_box_display(oid,80)
        self.assertEqual(self.ctx.undo.current_serial,0)
        self.w.record_results(token,[result],DOC)

    def test_rollback_preserves_later_callback_target_deletion(self):
        self.later_callback_edit(True)

    def test_rollback_preserves_later_callback_geometry_edit(self):
        self.later_callback_edit(False)

    def committed_fault(self, fault):
        row = self.apply([step('source',dict(op='box',origin=[0,0,0],size=[4,4,4]),False),
                          step('original',transform('source',scale=[1,2,1]))])[0]
        oid = row['object_id']
        history = self.ctx.undo.undo_names()
        token, descriptor = self.stage([step('moved',transform(oid,translation=[30,0,0]),replace=oid)])
        exchange = self.w.modeling_exchange
        calls, failures = [], []
        def exchange_fault(op,*args,**kwargs):
            calls.append(op)
            if op == 'modeling_publication':
                self.assertFalse(kwargs['is_error'],'committed geometry must never become a failure/rollback receipt')
                if fault in ('before','after','unavailable') and (not failures or fault == 'unavailable'):
                    failures.append(op)
                    if fault == 'after':
                        exchange(op,*args,**kwargs)
                    raise base.ai.WorkflowUnavailable('owned acknowledgment fault')
            return exchange(op,*args,**kwargs)
        selections = []
        def selection_fault(*args,**kwargs):
            selections.append(self.ctx.undo.current_serial)
            raise RuntimeError('owned post-commit selection fault')
        end = self.ctx.undo.end
        def end_reply_fault():
            end()
            raise RuntimeError('history end accepted, reply lost')
        with patch.object(self.w,'modeling_exchange',exchange_fault), patch.object(
                self.ctx.undo,'end',end_reply_fault if fault == 'history_reply' else end), patch.object(
                self.ctx,'select_by_names',selection_fault if fault == 'selection' else self.ctx.select_by_names):
            if fault == 'unavailable':
                with self.assertRaisesRegex(base.ai.WorkflowUnavailable,'modeling_committed_acknowledgment_unknown_inspect_no_replay'):
                    ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
                result = None
            else:
                try:
                    result = ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
                except Exception as exc:
                    self.fail('committed transaction did not reconcile: '+str(exc))
        self.assertEqual(calls.count('consume_modeling'),1,'receipt recovery re-executed geometry')
        self.assertEqual(calls.count('modeling_publication'),2 if fault in ('before','unavailable') else 1)
        if fault == 'selection':
            self.assertEqual(selections,[0],'selection fault was not after Undo finalization')
        self.assertEqual(self.m.object_count(),1)
        self.assertIsNotNone(kernel.master_of(self.m.file.Objects.FindId(oid).Geometry),'committed master was retired')
        self.assert_box_display(oid,30)
        self.assertEqual(len(bpy.data.objects),1)
        self.assertEqual(self.ctx.undo.current_serial,0)
        self.assertEqual(self.ctx.undo.undo_names(),history+['AI Design'])
        self.assertFalse(self.ctx.undo.can_redo)
        if result is not None:
            canonical = exchange('modeling_result',DOC,ticket=descriptor['ticket'])['result']
            self.assertEqual(result,canonical)
            self.assertFalse(result['is_error'])
            self.assertTrue(result['output']['applied'])
            self.assertEqual(result['output']['objects'][0]['object_id'],oid)
            self.w.record_results(token,[result],DOC)
        else:
            with self.assertRaisesRegex(base.ai.WorkflowUnavailable,'modeling_result_pending'):
                exchange('modeling_result',DOC,ticket=descriptor['ticket'])
        with self.assertRaises(base.ai.WorkflowUnavailable):
            ai_modeling.publish(self.app,self.w,descriptor,DOC,lambda:None)
        self.ctx.undo_last()
        self.assert_box_display(oid,0)
        self.ctx.redo_last()
        self.assert_box_display(oid,30)
        self.assertTrue(ai_modeling.inspect_object(self.app,oid)['airtight'])

    def test_history_end_lost_reply_is_already_committed(self):
        self.committed_fault('history_reply')

    def test_post_commit_selection_failure_is_best_effort(self):
        self.committed_fault('selection')

    def test_native_ack_failure_before_acceptance_records_receipt_only(self):
        self.committed_fault('before')

    def test_native_ack_failure_after_acceptance_returns_canonical_success(self):
        self.committed_fault('after')

    def test_native_ack_unavailable_retains_committed_geometry_history_and_masters(self):
        self.committed_fault('unavailable')

    def test_clock_feature_inspection_rejects_missing_bore_and_marker(self):
        import math
        rows = self.apply([step('plate',dict(op='cylinder',center=[0,0,0],radius=40,height=12))] + [
            step('marker_'+str(i),dict(op='cylinder',center=[26*math.cos(i*math.pi/6),26*math.sin(i*math.pi/6),12],radius=2,height=2)) for i in range(12)])
        with self.assertRaises(AssertionError):
            clock_geometry_evidence(self.app)
        plate = rows[0]['object_id']
        self.apply([step('cutter',dict(op='cylinder',center=[0,0,-1],radius=2.5,height=14),False),
                    step('bored_plate',dict(op='boolean',kind='difference',left=plate,right='cutter'),replace=plate)])
        self.assertEqual(clock_geometry_evidence(self.app)['markers']['count'],12)
        marker = rows[-1]['object_id']
        self.apply([step('moved_marker',transform(marker,translation=[1,0,0]),replace=marker)])
        with self.assertRaises(AssertionError):
            clock_geometry_evidence(self.app)

    def test_exact_shape_distance_through_real_native_tool_route(self):
        from narwhal3d.automation_tools import ApplicationReader
        rows = self.apply([step('left',dict(op='box',origin=[0,0,0],size=[4,4,4])),
                           step('right',dict(op='box',origin=[10,0,0],size=[4,4,4]))])
        left, right = [row['object_id'] for row in rows]
        prepared = self.w.prepare(DOC,continuation=True)
        outcome = self.w.finish(base.send(prepared,base.payload('openai_compatible','',
            [('measure_parts','narwhal_measure',{'left':left,'right':right})])),DOC)
        self.assertEqual(outcome['status'],'tool_calls')
        result = self.w.read_tool_result(outcome['token'],'measure_parts',ApplicationReader(self.app,'test'),DOC)
        self.assertFalse(result['is_error'])
        self.assertAlmostEqual(result['output']['distance'],6,places=6)
        self.assertFalse(result['output']['within_tolerance'])
        self.assertFalse(result['output']['unified_solid_verified'])
        self.w.record_results(outcome['token'],[result],DOC)
        self.apply([step('touching',transform(right,translation=(-6,0,0)),replace=right)],continuation=True)
        measurement = ai_modeling.measure_objects(self.app,left,right)
        self.assertAlmostEqual(measurement['distance'],0,places=6)
        self.assertTrue(measurement['within_tolerance'])
        self.assertEqual(ai_modeling.measure_objects(self.app,left,'00000000-0000-0000-0000-000000000001')['code'],'object_not_found')

    def test_stale_context_and_failed_operation_publish_nothing(self):
        self.w.modeling_exchange('modeling_mode', DOC, mode='build')
        token, descriptor = self.stage([step('bad', dict(op='extrude', source='00000000-0000-0000-0000-000000000001', distance=12, direction=[0, 0, 1], solid=True))])
        result = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.assertTrue(result['is_error']); self.assertIs(result['output']['applied'], False)
        self.assertEqual(self.m.object_count(), 0); self.assertFalse(self.ctx.undo.can_undo)
        self.w.record_results(token, [result], DOC)
        token, descriptor = self.stage([step('sphere', dict(op='sphere', center=[0, 0, 0], radius=4))], True)
        self.m.file.Strings['outside edit'] = 'must survive'
        with self.assertRaises(base.ai.WorkflowUnavailable):
            ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.assertEqual(self.m.object_count(), 0)
        self.assertEqual(self.m.file.Strings['outside edit'], 'must survive')

    def test_create_empty_layer_explicit_parent_review_undo_and_save(self):
        # 1. Review mode creates one root empty layer only after explicit approval.
        token, descriptor = self.stage([
            step('root_layer', dict(op='create_layer', name='Assembly', parent_id=None, color=[30, 60, 120]))
        ])
        self.assertEqual(descriptor['status'], 'modeling_review_required')
        with self.assertRaises(base.ai.WorkflowUnavailable):
            ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.modeling_exchange('decide_modeling', DOC, ticket=descriptor['ticket'],
                                 current=ai_modeling.context(self.app, DOC), allow=True)
        result = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [result], DOC)
        self.assertFalse(result['is_error'], result)
        self.assertEqual(result['output']['objects'], [])
        root_fact = result['output']['layer']
        self.assertEqual(root_fact['name'], 'Assembly')
        self.assertIsNone(root_fact['parent_id'])
        self.assertEqual(root_fact['color'], [30, 60, 120, 255])
        self.assertTrue(root_fact['visible'] and root_fact['inherited_visible'])
        self.assertFalse(root_fact['locked'] or root_fact['inherited_locked'])
        self.assertEqual(root_fact['object_count'], 0)
        self.assertEqual(self.m.object_count(), 0)
        self.assertEqual(self.ctx.undo.current_serial, 0)

        # 2. Child empty layer under explicit parent preserves ParentLayerId across Undo/Redo and .3dm save.
        self.w.modeling_exchange('modeling_mode', DOC, mode='build')
        parent_id = root_fact['layer_id']
        token, descriptor = self.stage([
            step('child_layer', dict(op='create_layer', name='Fasteners', parent_id=parent_id, color=None))
        ], continuation=True)
        result = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [result], DOC)
        self.assertFalse(result['is_error'], result)
        child_fact = result['output']['layer']
        self.assertEqual(child_fact['parent_id'], parent_id)
        self.assertEqual(child_fact['object_count'], 0)
        self.assertEqual(len(self.m.file.Layers), 3)
        self.assertEqual(len(self.ctx.undo.undo_names()), 2)

        self.ctx.undo_last()
        self.assertEqual(len(self.m.file.Layers), 2)
        self.ctx.redo_last()
        self.assertEqual(len(self.m.file.Layers), 3)
        restored_child = next(l for l in self.m.file.Layers if str(l.Id) == child_fact['layer_id'])
        self.assertEqual(str(restored_child.ParentLayerId), parent_id)

        with tempfile.TemporaryDirectory(prefix='ai-create-layer-') as folder:
            path = str(Path(folder) / 'layers.3dm')
            self.assertTrue(self.m.save(path))
            reopened = model.NarwhalModel.load(path)
            saved_child = next(l for l in reopened.file.Layers if str(l.Id) == child_fact['layer_id'])
            self.assertEqual(saved_child.Name, 'Fasteners')
            self.assertEqual(str(saved_child.ParentLayerId), parent_id)
            self.assertEqual(reopened.object_count(), 0)

    def test_create_layer_refuses_duplicates_locked_hidden_parents_and_cancellation(self):
        self.w.modeling_exchange('modeling_mode', DOC, mode='build')
        # Duplicate root sibling name is refused without mutating layers or Undo.
        token, descriptor = self.stage([
            step('dup_default', dict(op='create_layer', name='default', parent_id=None, color=None))
        ])
        result = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [result], DOC)
        self.assertTrue(result['is_error'])
        self.assertEqual(result['output']['reason'], 'duplicate_layer_name')
        self.assertEqual(len(self.m.file.Layers), 1)
        self.assertFalse(self.ctx.undo.can_undo)

        # Create a locked parent and a hidden parent fixture.
        self.ctx.undo.begin('Owned parent fixtures')
        locked_idx = self.m.add_layer('LockedParent')
        self.m.set_layer_locked(locked_idx, True)
        hidden_idx = self.m.add_layer('HiddenParent')
        self.m.set_layer_visible(hidden_idx, False)
        self.ctx.undo.end()
        locked_id = str(self.m.file.Layers[locked_idx].Id)
        hidden_id = str(self.m.file.Layers[hidden_idx].Id)
        layers_before = len(self.m.file.Layers)
        undo_before = len(self.ctx.undo.undo_names())

        for parent_id, expected_reason in [(locked_id, 'parent_layer_locked'), (hidden_id, 'parent_layer_hidden')]:
            token, descriptor = self.stage([
                step('blocked', dict(op='create_layer', name='Child', parent_id=parent_id, color=None))
            ], continuation=True)
            result = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
            self.w.record_results(token, [result], DOC)
            self.assertTrue(result['is_error'])
            self.assertEqual(result['output']['reason'], expected_reason)
            self.assertEqual(len(self.m.file.Layers), layers_before)
            self.assertEqual(len(self.ctx.undo.undo_names()), undo_before)

        # Cancellation during preparing publishes nothing and opens no Undo record.
        token, descriptor = self.stage([
            step('cancelled', dict(op='create_layer', name='Cancelled', parent_id=None, color=None))
        ], continuation=True)
        job = ai_modeling.publish_steps(self.app, self.w, descriptor, DOC, lambda: None)
        self.assertEqual(next(job)['phase'], 'preparing')
        job.close()
        self.w.invalidate()
        self.assertEqual(len(self.m.file.Layers), layers_before)
        self.assertEqual(len(self.ctx.undo.undo_names()), undo_before)

    def test_update_layer_review_undo_layers_read_and_refusals(self):
        from narwhal3d.automation_tools import ApplicationReader
        self.ctx.undo.begin('Owned layer fixtures')
        work_idx = self.m.add_layer('Work', (10, 20, 30))
        sib_idx = self.m.add_layer('Sibling', (40, 50, 60))
        self.m.set_layer_visible(sib_idx, False)
        self.m.set_layer_locked(sib_idx, True)
        self.ctx.undo.end()
        default_id = str(self.m.file.Layers[0].Id)
        work_id = str(self.m.file.Layers[work_idx].Id)
        sib_id = str(self.m.file.Layers[sib_idx].Id)

        # 1. Review mode updates name/color/current in one Undo record and reflects in narwhal.layers.
        token, descriptor = self.stage([
            step('edit', dict(
                op='update_layer',
                layer_id=work_id,
                name='Frame',
                color=[200, 100, 50],
                make_current=True,
            ))
        ])
        self.assertEqual(descriptor['status'], 'modeling_review_required')
        self.w.modeling_exchange('decide_modeling', DOC, ticket=descriptor['ticket'],
                                 current=ai_modeling.context(self.app, DOC), allow=True)
        result = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [result], DOC)
        self.assertFalse(result['is_error'], result)
        fact = result['output']['layer']
        self.assertEqual(fact['name'], 'Frame')
        self.assertEqual(fact['color'], [200, 100, 50, 255])
        self.assertTrue(fact['is_current'])
        self.assertEqual(self.m.current_layer_index, work_idx)

        reader = ApplicationReader(self.app, '0.0.0')
        layers_page = reader.read('narwhal.layers', {'offset': 0, 'limit': 32})['layers']
        work_row = next(r for r in layers_page if r['layer_id'] == work_id.lower())
        self.assertEqual(work_row['name'], 'Frame')
        ws = reader.read('narwhal.workspace', {})
        self.assertEqual(ws['current_layer_index'], work_idx)

        # Undo restores previous name, color, and current_layer_index; Redo re-applies them.
        self.assertEqual(len(self.ctx.undo.undo_names()), 2)
        self.ctx.undo_last()
        self.assertEqual(self.m.file.Layers[work_idx].Name, 'Work')
        self.assertEqual(list(self.m.file.Layers[work_idx].Color), [10, 20, 30, 255])
        self.assertEqual(self.m.current_layer_index, 0)
        self.ctx.redo_last()
        self.assertEqual(self.m.file.Layers[work_idx].Name, 'Frame')
        self.assertEqual(self.m.current_layer_index, work_idx)

        # 2. Refusals (duplicate sibling name, hiding/locking current, making hidden/locked current) leave zero extra Undo.
        self.w.modeling_exchange('modeling_mode', DOC, mode='build')
        undo_before = len(self.ctx.undo.undo_names())
        for bad_action, expected_reason in [
            (dict(op='update_layer', layer_id=sib_id, name='frame'), 'duplicate_layer_name'),
            (dict(op='update_layer', layer_id=work_id, visible=False), 'current_layer_cannot_be_hidden'),
            (dict(op='update_layer', layer_id=work_id, locked=True), 'current_layer_cannot_be_locked'),
            (dict(op='update_layer', layer_id=sib_id, make_current=True), 'current_layer_cannot_be_hidden'),
        ]:
            token, descriptor = self.stage([step('bad', bad_action)], continuation=True)
            res = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
            self.w.record_results(token, [res], DOC)
            self.assertTrue(res['is_error'])
            self.assertEqual(res['output']['reason'], expected_reason)
            self.assertEqual(len(self.ctx.undo.undo_names()), undo_before)

        # Combining make_current=True with visible=False is refused at conversation acceptance before staging.
        self.call += 1
        prepared = self.w.prepare(DOC, continuation=True)
        bad_combo = dict(label='Bad combo', steps=[step('bad_combo', dict(
            op='update_layer', layer_id=default_id, visible=False, make_current=True,
        ))])
        combo_outcome = self.w.finish(base.send(prepared, base.payload(
            'openai_compatible', '', [(f'batch_{self.call}', 'narwhal_model', bad_combo)])), DOC)
        self.assertNotEqual(combo_outcome['status'], 'tool_calls', combo_outcome)
        self.assertEqual(len(self.ctx.undo.undo_names()), undo_before)

        # Simultaneous unhide + unlock + make_current succeeds and updates narwhal.layers.
        token, descriptor = self.stage([step('unblock', dict(
            op='update_layer', layer_id=sib_id, visible=True, locked=False, make_current=True,
        ))], continuation=True)
        ok_res = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [ok_res], DOC)
        self.assertFalse(ok_res['is_error'], ok_res)
        self.assertEqual(self.m.current_layer_index, sib_idx)
        layers_after = reader.read('narwhal.layers', {'offset': 0, 'limit': 32})['layers']
        sib_row = next(r for r in layers_after if r['layer_id'] == sib_id.lower())
        self.assertTrue(sib_row['visible_local'])
        self.assertFalse(sib_row['locked_local'])

        # Precaught undo snapshot refreshes current_layer_id when current layer changed before note_change().
        default_idx = 0
        self.m.precapture_snapshot(lambda: (len(self.m.file.Objects), len(self.m.file.Layers)))
        self.m.set_current_layer(default_idx)
        token, descriptor = self.stage([step('recolor_cur', dict(
            op='update_layer', layer_id=work_id, make_current=True,
        ))], continuation=True)
        precap_res = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [precap_res], DOC)
        self.assertFalse(precap_res['is_error'], precap_res)
        self.assertEqual(self.m.current_layer_index, work_idx)
        self.ctx.undo_last()
        self.assertEqual(self.m.current_layer_index, default_idx)

    def test_create_group_explicit_uuids_undo_redo_save_and_rollback(self):
        rows = self.apply([
            step('a', dict(op='box', origin=[0, 0, 0], size=[2, 2, 2])),
            step('b', dict(op='box', origin=[10, 0, 0], size=[2, 2, 2])),
            step('c', dict(op='box', origin=[20, 0, 0], size=[2, 2, 2])),
        ])
        id_a, id_b, id_c = [row['object_id'] for row in rows]
        self.assertEqual(len(self.m.file.Groups), 0)

        # Create one group from explicit existing UUIDs (a, b); c stays ungrouped.
        token, descriptor = self.stage([
            step('grp', dict(op='create_group', object_ids=[id_a, id_b], name='Hull Pair'))
        ], continuation=True)
        result = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [result], DOC)
        self.assertFalse(result['is_error'], result)
        grp = result['output']['group']
        self.assertEqual(grp['identity_scope'], 'stable_uuid_not_name_or_index')
        self.assertEqual(grp['name'], 'Hull Pair')
        self.assertEqual(grp['member_ids'], [id_a.lower(), id_b.lower()])
        self.assertEqual(grp['member_count'], 2)
        self.assertEqual(len(self.m.file.Groups), 1)
        self.assertEqual(str(self.m.file.Groups[0].Id).lower(), grp['group_id'])
        self.assertEqual(list(self.m.file.Objects.FindId(id_a).Attributes.GetGroupList2()), [0])
        self.assertEqual(list(self.m.file.Objects.FindId(id_b).Attributes.GetGroupList2()), [0])
        self.assertEqual(list(self.m.file.Objects.FindId(id_c).Attributes.GetGroupList2() or []), [])

        # Undo restores both group table AND object memberships; Redo restores them.
        self.assertEqual(len(self.ctx.undo.undo_names()), 2)
        self.ctx.undo_last()
        self.assertEqual(len(self.m.file.Groups), 0)
        self.assertEqual(list(self.m.file.Objects.FindId(id_a).Attributes.GetGroupList2() or []), [])
        self.assertEqual(list(self.m.file.Objects.FindId(id_b).Attributes.GetGroupList2() or []), [])
        self.ctx.redo_last()
        self.assertEqual(len(self.m.file.Groups), 1)
        self.assertEqual(str(self.m.file.Groups[0].Id).lower(), grp['group_id'])
        self.assertEqual(list(self.m.file.Objects.FindId(id_a).Attributes.GetGroupList2()), [0])
        self.assertEqual(list(self.m.file.Objects.FindId(id_b).Attributes.GetGroupList2()), [0])

        # Missing object UUID is refused with zero mutation and zero extra Undo records.
        missing = '99999999-9999-4999-8999-999999999999'
        token, descriptor = self.stage([
            step('grp_missing', dict(op='create_group', object_ids=[id_a, missing], name=None))
        ], continuation=True)
        res_missing = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [res_missing], DOC)
        self.assertTrue(res_missing['is_error'])
        self.assertEqual(res_missing['output']['reason'], 'object_not_found')
        self.assertIs(res_missing['output']['applied'], False)
        self.assertTrue(res_missing['output']['rollback_confirmed'])
        self.assertEqual(len(self.m.file.Groups), 1)
        self.assertEqual(len(self.ctx.undo.undo_names()), 2)

        # Duplicate explicit name is refused with zero mutation.
        token, descriptor = self.stage([
            step('grp_dup_name', dict(op='create_group', object_ids=[id_c], name='hull pair'))
        ], continuation=True)
        res_dup = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [res_dup], DOC)
        self.assertTrue(res_dup['is_error'])
        self.assertEqual(res_dup['output']['reason'], 'group_name_collision')
        self.assertEqual(len(self.m.file.Groups), 1)

        # Mid-publication failure rolls back both group table and object memberships.
        real_exchange = self.w._exchange
        def fail_receipt(payload):
            if payload.get('op') == 'check_modeling_receipt':
                raise base.ai.WorkflowUnavailable('modeling_group_unverified')
            return real_exchange(payload)
        token, descriptor = self.stage([
            step('grp_rb', dict(op='create_group', object_ids=[id_c], name='Rollback Group'))
        ], continuation=True)
        with patch.object(self.w, '_exchange', side_effect=fail_receipt):
            res_rb = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [res_rb], DOC)
        self.assertTrue(res_rb['is_error'])
        self.assertIs(res_rb['output']['applied'], False)
        self.assertTrue(res_rb['output']['rollback_confirmed'])
        self.assertEqual(len(self.m.file.Groups), 1)
        self.assertEqual(list(self.m.file.Objects.FindId(id_c).Attributes.GetGroupList2() or []), [])
        self.assertEqual(len(self.ctx.undo.undo_names()), 2)

        # Save and reload preserves group identity, name, and memberships.
        with tempfile.TemporaryDirectory(prefix='ai-group-') as folder:
            path = str(Path(folder) / 'grouped.3dm')
            self.assertTrue(self.m.save(path))
            reopened = model.NarwhalModel.load(path)
            self.assertEqual(len(reopened.file.Groups), 1)
            self.assertEqual(str(reopened.file.Groups[0].Id).lower(), grp['group_id'])
            self.assertEqual(reopened.file.Groups[0].Name, 'Hull Pair')
            self.assertEqual(list(reopened.file.Objects.FindId(id_a).Attributes.GetGroupList2()), [0])
            self.assertEqual(list(reopened.file.Objects.FindId(id_b).Attributes.GetGroupList2()), [0])
            self.assertEqual(list(reopened.file.Objects.FindId(id_c).Attributes.GetGroupList2() or []), [])


    def sparse_group_fixture(self):
        for name in ('Deleted','Survivor','Last'):
            g=r3.Group();g.Name=name;self.m.file.Groups.Add(g)
        gids=[str(g.Id) for g in self.m.file.Groups]
        a=r3.ObjectAttributes();a.AddToGroup(1);a.AddToGroup(2)
        oid=str(self.m.file.Objects.AddPoint(r3.Point3d(1,2,3),a))
        self.m.file.Groups.Delete(gids[0])
        return oid,gids
    def sparse_group_members(self,oid):return list(self.m.file.Objects.FindId(oid).Attributes.GetGroupList2() or [])
    def test_sparse_create_undo_redo_save(self):
        oid,gids=self.sparse_group_fixture()
        baseline=self.m.group_records()
        self.assertEqual([r['Index'] for r in baseline],[1,2])
        self.apply([step('new',dict(op='create_group',name='New',object_ids=[oid]))])
        self.assertEqual(self.sparse_group_members(oid),[1,2,3])
        created=self.m.group_records()[-1]['Id']
        self.assertEqual(len(self.ctx.undo.undo_names()),1)
        self.ctx.undo_last()
        self.assertEqual(self.m.group_records(),baseline)
        self.assertEqual(self.sparse_group_members(oid),[1,2])
        self.ctx.redo_last()
        self.assertEqual(self.sparse_group_members(oid),[1,2,3])
        self.assertEqual(self.m.group_records()[-1]['Id'],created)
        with tempfile.TemporaryDirectory() as folder:
            path=str(Path(folder)/'sparse.3dm');self.assertTrue(self.m.save(path))
            fresh=r3.File3dm.Read(path)
            by_slot={g.Index:str(g.Id) for g in fresh.Groups}
            self.assertEqual([by_slot[i] for i in fresh.Objects.FindId(oid).Attributes.GetGroupList2()],[gids[1],gids[2],created])
    def test_sparse_receipt_failure_rolls_back(self):
        oid,_=self.sparse_group_fixture();before=self.m.group_records();members=self.sparse_group_members(oid)
        self.w.modeling_exchange('modeling_mode',DOC,mode='build')
        _,d=self.stage([step('new',dict(op='create_group',name=None,object_ids=[oid]))])
        exchange=self.w._exchange
        def fail(data):
            if data.get('op')=='check_modeling_receipt':raise RuntimeError('injected receipt failure')
            return exchange(data)
        with patch.object(self.w,'_exchange',fail):result=ai_modeling.publish(self.app,self.w,d,DOC,lambda:None)
        self.assertTrue(result['is_error']);self.assertTrue(result['output']['rollback_confirmed'])
        self.assertEqual(self.m.group_records(),before);self.assertEqual(self.sparse_group_members(oid),members)
        self.assertEqual(len(self.ctx.undo.undo_names()),0)
        self.assertNotIn('fingerprint',result['output']['before_revision'])
        self.assertNotIn('fingerprint',result['output']['after_revision'])
        self.assertEqual(result['output']['before_revision'],result['output']['after_revision'])
    def test_snapshot_failure_finishes_spent_ticket_without_mutation(self):
        oid,_=self.sparse_group_fixture();before=self.m.file.Encode()
        self.w.modeling_exchange('modeling_mode',DOC,mode='build')
        _,d=self.stage([step('new',dict(op='create_group',name=None,object_ids=[oid]))])
        with patch.object(self.m,'snapshot',side_effect=RuntimeError('injected snapshot failure')):
            result=ai_modeling.publish(self.app,self.w,d,DOC,lambda:None)
        self.assertTrue(result['is_error']);self.assertTrue(result['output']['rollback_confirmed'])
        self.assertEqual(self.m.file.Encode(),before);self.assertEqual(len(self.ctx.undo.undo_names()),0)
        again=self.w.modeling_exchange('modeling_result',DOC,ticket=d['ticket'])['result']
        self.assertEqual(result,again)
        with self.assertRaises(base.ai.WorkflowUnavailable):ai_modeling.publish(self.app,self.w,d,DOC,lambda:None)
    def test_sparse_cancel_finishes_ticket(self):
        oid,_=self.sparse_group_fixture();before=self.m.file.Encode()
        self.w.modeling_exchange('modeling_mode',DOC,mode='build')
        _,d=self.stage([step('new',dict(op='create_group',name=None,object_ids=[oid]))])
        job=ai_modeling.publish_steps(self.app,self.w,d,DOC,lambda:None)
        self.assertEqual(next(job)['phase'],'preparing');job.close()
        result=self.w.modeling_exchange('modeling_result',DOC,ticket=d['ticket'])['result']
        self.assertTrue(result['is_error']);self.assertTrue(result['output']['rollback_confirmed'])
        self.assertEqual(result['output']['reason'],'modeling_cancelled')
        self.assertEqual(self.m.file.Encode(),before);self.assertEqual(len(self.ctx.undo.undo_names()),0)
        self.assertEqual(result['output']['before_revision'],result['output']['after_revision'])
    def test_sparse_document_switch_finishes_without_replaying(self):
        oid,_=self.sparse_group_fixture();before=self.m.file.Encode();old=self.m
        self.w.modeling_exchange('modeling_mode',DOC,mode='build')
        _,d=self.stage([step('new',dict(op='create_group',name=None,object_ids=[oid]))])
        job=ai_modeling.publish_steps(self.app,self.w,d,DOC,lambda:None)
        self.assertEqual(next(job)['phase'],'preparing')
        self.app.model=model.NarwhalModel()
        try:next(job)
        except StopIteration as done:result=done.value
        self.assertTrue(result['is_error']);self.assertEqual(old.file.Encode(),before)
        self.assertTrue(result['output']['rollback_confirmed'])
        self.assertEqual(len(self.app.model.file.Groups),0)


    def test_sparse_success_revision_receipt_matches_actual_document(self):
        oid,_=self.sparse_group_fixture();before=ai_modeling.context(self.app,DOC)
        self.w.modeling_exchange('modeling_mode',DOC,mode='build')
        _,d=self.stage([step('new',dict(op='create_group',name=None,object_ids=[oid]))])
        result=ai_modeling.publish(self.app,self.w,d,DOC,lambda:None)
        after=ai_modeling.context(self.app,DOC)
        self.assertFalse(result['is_error'])
        receipt=result['output']
        self.assertEqual(receipt['before_revision']['fingerprint'],before['fingerprint'])
        self.assertEqual(receipt['after_revision']['fingerprint'],after['fingerprint'])
        self.assertNotEqual(before['fingerprint'],after['fingerprint'])
        self.assertEqual(receipt['after_revision']['undo_top_serial'],self.ctx.undo.top_serial)
        self.assertEqual(receipt['after_revision']['document_session'],DOC)



    def test_sparse_callback_group_membership_survives_owned_rollback(self):
        oid,_=self.sparse_group_fixture();self.w.modeling_exchange('modeling_mode',DOC,mode='build')
        _,d=self.stage([step('new',dict(op='create_group',name='Owned',object_ids=[oid]))])
        exchange=self.w._exchange;callback=[]
        def fail(data):
            if data.get('op')=='check_modeling_receipt':
                g=r3.Group();g.Name='External';self.m.file.Groups.Add(g)
                rec=self.m.group_records()[-1];callback.append(rec['Id'])
                self.m.file.Objects.FindId(oid).Attributes.AddToGroup(rec['Index'])
                raise RuntimeError('callback failure after external group edit')
            return exchange(data)
        with patch.object(self.w,'_exchange',fail):result=ai_modeling.publish(self.app,self.w,d,DOC,lambda:None)
        self.assertTrue(result['is_error'])
        records=self.m.group_records()
        self.assertEqual([r['Name'] for r in records],['Survivor','Last','External'])
        slots={r['Index']:r['Id'] for r in records}
        self.assertEqual([slots[i] for i in self.sparse_group_members(oid)], [records[0]['Id'],records[1]['Id'],callback[0]])
        self.assertIsNone(result['output']['applied'])
        self.assertFalse(result['output']['rollback_confirmed'])

    def test_update_group_and_ungroup_explicit_uuids_undo_redo_and_refusals(self):
        rows = self.apply([
            step('a', dict(op='box', origin=[0, 0, 0], size=[2, 2, 2])),
            step('b', dict(op='box', origin=[10, 0, 0], size=[2, 2, 2])),
            step('c', dict(op='box', origin=[20, 0, 0], size=[2, 2, 2])),
        ])
        id_a, id_b, id_c = [row['object_id'] for row in rows]
        reader = ai_modeling.ModelingReader(self.app, 'test', DOC, lambda: None)
        self.addCleanup(reader.close)

        token, descriptor = self.stage([
            step('grp', dict(op='create_group', object_ids=[id_a, id_b], name='Hull Pair'))
        ], continuation=True)
        created = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [created], DOC)
        gid = created['output']['group']['group_id']

        # Combined update_group: add id_c and remove id_a -> [id_b, id_c] in one Undo record.
        undo_before = len(self.ctx.undo.undo_names())
        token, descriptor = self.stage([
            step('upd', dict(op='update_group', group_id=gid, add=[id_c], remove=[id_a]))
        ], continuation=True)
        updated = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [updated], DOC)
        self.assertFalse(updated['is_error'], updated)
        grp_upd = updated['output']['group']
        self.assertEqual(grp_upd['group_id'], gid)
        self.assertEqual(grp_upd['member_ids'], [id_b.lower(), id_c.lower()])
        self.assertEqual(grp_upd['member_count'], 2)
        self.assertTrue(grp_upd['group_retained'])
        self.assertEqual(len(self.ctx.undo.undo_names()), undo_before + 1)
        page = reader.read('narwhal.groups', {'offset': 0, 'limit': 32})
        self.assertEqual(page['groups'][0]['group_id'], gid)
        self.assertEqual(page['groups'][0]['member_object_ids'], [id_b.lower(), id_c.lower()])

        # Undo and Redo restore memberships cleanly.
        self.ctx.undo_last()
        page_undone = reader.read('narwhal.groups', {'offset': 0, 'limit': 32})
        self.assertEqual(page_undone['groups'][0]['member_object_ids'], [id_a.lower(), id_b.lower()])
        self.ctx.redo_last()
        page_redone = reader.read('narwhal.groups', {'offset': 0, 'limit': 32})
        self.assertEqual(page_redone['groups'][0]['member_object_ids'], [id_b.lower(), id_c.lower()])

        # Refusals: unknown group, non-member removal, already-present add -> zero Undo records.
        undo_now = len(self.ctx.undo.undo_names())
        for label, bad_action, expected_reason in [
            ('unknown', dict(op='update_group', group_id='99999999-9999-4999-8999-999999999999', add=[id_a], remove=[]), 'group_not_found'),
            ('non_member', dict(op='update_group', group_id=gid, add=[], remove=[id_a]), 'not_group_member'),
            ('already_member', dict(op='update_group', group_id=gid, add=[id_b], remove=[]), 'already_group_member'),
        ]:
            token, descriptor = self.stage([step(label, bad_action)], continuation=True)
            res = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
            self.w.record_results(token, [res], DOC)
            self.assertTrue(res['is_error'], label)
            self.assertEqual(res['output']['reason'], expected_reason, label)
            self.assertEqual(len(self.ctx.undo.undo_names()), undo_now)

        # Removing the last members via ungroup detaches all members and retains the empty group row.
        token, descriptor = self.stage([
            step('ungrp', dict(op='ungroup', group_id=gid))
        ], continuation=True)
        ungrouped = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [ungrouped], DOC)
        self.assertFalse(ungrouped['is_error'], ungrouped)
        self.assertEqual(ungrouped['output']['group']['member_count'], 0)
        self.assertTrue(ungrouped['output']['group']['group_retained'])
        self.assertEqual(len(self.ctx.undo.undo_names()), undo_now + 1)
        page_empty = reader.read('narwhal.groups', {'offset': 0, 'limit': 32})
        self.assertEqual(page_empty['total_count'], 1)
        self.assertEqual(page_empty['groups'][0]['group_id'], gid)
        self.assertEqual(page_empty['groups'][0]['member_count'], 0)
        self.assertEqual(page_empty['groups'][0]['member_object_ids'], [])

        # Repeating ungroup on the already-empty group is refused cleanly.
        token, descriptor = self.stage([
            step('ungrp_again', dict(op='ungroup', group_id=gid))
        ], continuation=True)
        res_empty = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [res_empty], DOC)
        self.assertTrue(res_empty['is_error'])
        self.assertEqual(res_empty['output']['reason'], 'group_empty')



def host_mutations():
    """Re-break real SDK producers in memory; never edit working source files."""
    import inspect
    variants = [
        ('register_replacement_before_sdk_delete','publish_steps',
         [('replaced.append(attempt)','pass')],
         'test_failed_add_after_delete_restores_uuid_attributes_display_and_history'),
        ('restore_missing_failed_replacement','publish_steps',
         [("obj is None and attempt['failed']",'False')],
         'test_failed_add_after_delete_restores_uuid_attributes_display_and_history'),
        ('do_not_resurrect_callback_deletion','publish_steps',
         [("obj is None and attempt['failed']",'obj is None')],
         'test_rollback_preserves_later_callback_target_deletion'),
        ('do_not_overwrite_callback_geometry','publish_steps',
         [("obj is not None and obj.Geometry.Encode() == attempt['encoded']",'obj is not None')],
         'test_rollback_preserves_later_callback_geometry_edit'),
        ('selection_after_irreversible_boundary','publish_steps',
         [('        committed = True',"        ctx.select_by_names([o['name'] for o in output_objects], already_expanded=True)\n        committed = True")],
         'test_post_commit_selection_failure_is_best_effort'),
        ('ack_outside_rollback_boundary','publish_steps',
         [('        committed = True',"        workflow.modeling_exchange('modeling_publication', document_session, ticket=ticket, output=output, is_error=False)\n        committed = True")],
         'test_native_ack_failure_before_acceptance_records_receipt_only'),
        ('ack_query_lost_accepted_reply','publish_steps',
         [("                    result = workflow.modeling_exchange('modeling_result', document_session, ticket=ticket)['result']",
           "                    raise ai_assistant.WorkflowUnavailable('lost_result')")],
         'test_native_ack_failure_after_acceptance_returns_canonical_success'),
        ('ack_retry_pending_receipt_only','publish_steps',
         [("if str(failure) != 'modeling_result_pending':",'if True:')],
         'test_native_ack_failure_before_acceptance_records_receipt_only'),
        ('retain_committed_master_on_ack_failure','publish_steps',
         [("published = {s['id'] for s in batch['steps'] if s['publish']} if committed else set()",'published = set()')],
         'test_native_ack_unavailable_retains_committed_geometry_history_and_masters'),
        ('history_end_reply_not_a_rollback','publish_steps',
         [('if ctx.undo.current_serial != 0 or ctx.undo.top_serial != serial:','if True:')],
         'test_history_end_lost_reply_is_already_committed'),
        ('revolve_curve_precondition','_construct',[("if not isinstance(profile,r3.Curve):",'if False:')],
         'test_curve_construction_rejects_noncurve_sources_with_actionable_reason'),
        ('pipe_curve_precondition','_construct',[("if not isinstance(rail,r3.Curve):",'if False:')],
         'test_curve_construction_rejects_noncurve_sources_with_actionable_reason'),
        ('export_refuses_overwrite_race','export_with_local_destination',
         [('os.link(staged,destination)','os.replace(staged,destination)')],
         'test_export_destination_race_cannot_clobber_a_new_external_file'),
        ('export_rechecks_picker_context','export_with_local_destination',
         [("if app.model is not captured_model or app.model.file is not captured_file or context(app,document_session)!=expected:",
           'if False:')], 'test_export_document_switch_during_local_picker_writes_nothing'),
        ('revolve_actual_sweep','_construct',[("action['start_degrees'], action['end_degrees']","action['start_degrees'], action['start_degrees']+90")],
         'test_revolved_exact_solid_surface_and_followup_roundtrip'),
        ('revolve_actual_start','_construct',[("action['start_degrees'], action['end_degrees']","0, action['end_degrees']-action['start_degrees']")],
         'test_revolved_exact_solid_surface_and_followup_roundtrip'),
        ('pipe_actual_radius','_construct',[("action['radius'], cap=action['cap']","action['radius']/2, cap=action['cap']")],
         'test_exact_dependent_pipes_followup_undo_and_roundtrip'),
        ('pipe_requested_caps','_construct',[("cap=action['cap']","cap=False")],
         'test_exact_dependent_pipes_followup_undo_and_roundtrip'),
        ('reject_open_boolean_operands', '_construct',
         [("if not all(inspect_geometry(g,1e-7)['airtight'] for g in (left,right)):", 'if False:')],
         'test_open_loft_is_not_misrepresented_as_a_solid_boolean_operand'),
        ('sample_actual_curve_shape','sample_curve',[('curve.PointAt(t)','curve.PointAt(domain.T0)')],
         'test_dense_curve_shape_can_be_studied_remade_and_compared_without_rebuild'),
        ('measure_curve_candidate_deviation','compare_curves_approx',[('row.append(distance)','row.append(0.0)')],
         'test_dense_curve_shape_can_be_studied_remade_and_compared_without_rebuild'),
        ('preserve_rational_nurbs_weights', '_construct',
         [('curve.Points[i] = r3.Point4d(*point)', 'curve.Points[i] = r3.Point4d(point[0],point[1],point[2],1.0)')],
         'test_exact_nurbs_inspection_reconstruction_and_control_point_edit'),
        ('planar_profile_failure_not_success', 'inspect_geometry',
         [("facts['profile_usable_for_solid'] = False", "facts['profile_usable_for_solid'] = True"),
                   ("facts['profile_usable_for_solid'] = bool(shape is not None and occt.is_airtight(shape))", "facts['profile_usable_for_solid'] = True")],
         'test_explicit_2d_refuses_closed_crossing_profile_then_accepts_usable_outline'),
        ('exact_distance', 'measure_objects', [('distance = bridge._occt().minimum_distance(*shapes)', 'distance = 0.0')],
         'test_exact_shape_distance_through_real_native_tool_route'),
        ('apply_object_attributes', 'publish_steps', [('setattr(attrs, field, value)', 'pass')],
         'test_attribute_edits_preserve_uuid_exact_geometry_undo_and_save'),
        ('restore_owned_attributes', 'publish_steps',
         [('if obj is not None and getattr(obj.Attributes, field) == owned:', 'if False:')],
         'test_attribute_rollback_preserves_original_and_unrelated_callback_edit'),
        ('master_recipe_coherence', '_construct',
         [('moved = bridge.transform_geometry(geom, ', 'geom.Transform('),
          ('return moved if moved is not None else geom', 'return geom')],
         'test_review_dependent_boolean_and_followup_stable_uuid_undo_roundtrip'),
        ('close_undo_record', 'publish_steps', [('        try:\n            ctx.undo.end()\n        except Exception:', '        try:\n            pass\n        except Exception:')],
         'test_review_dependent_boolean_and_followup_stable_uuid_undo_roundtrip'),
        ('guard_before_sdk_insert', 'publish_steps',
         [("ctx.add_geometry(geom, step['name'], publication_check=check)", "ctx.add_geometry(geom, step['name'])")],
         'test_backing_file_switch_is_guarded_before_sdk_insertion'),
        ('cleanup_owned_allocations', 'publish_steps',
         [('ctx._remove_publication_allocations(allocations)', "ctx._remove_publication_allocations({'objects': [], 'meshes': []})")],
         'test_document_switch_callback_rolls_back_only_ai_allocations'),
        ('bevel_selected_edges_not_all_edges', '_construct',
         [('edge_indices=plan[\'edge_indices\'])', 'edge_indices=None)')],
         'test_selected_edge_bevel_four_vertical_box_edges_and_refusals'),
        ('old_file_undo_history', 'publish_steps',
         [('if unchanged or model.file is not file:', 'if unchanged:'),
          ('            if model.file is not file:\n                ctx.undo.abandon()\n            else:\n                ctx.undo.end()', '            ctx.undo.end()')],
         'test_backing_file_switch_is_guarded_before_sdk_insertion'),
    ]
    for label, method, changes, test in variants:
        source = inspect.getsource(getattr(ai_modeling, method))
        for old, new in changes:
            assert source.count(old) == 1, (label, 'mutation anchor changed')
            source = source.replace(old, new, 1)
        namespace = dict(ai_modeling.__dict__)
        exec(compile(source, '<actual-host-modeling-mutation>', 'exec'), namespace)
        with patch.object(ai_modeling, method, namespace[method]):
            result = unittest.TestResult()
            ModelingHost(test).run(result)
            assert result.failures and not result.errors, (label, result.failures, result.errors)
        print('ACTUAL_HOST_MUTATION_KILLED', label, flush=True)
    from narwhal3d.kernel import occt_backend
    with patch.object(occt_backend, 'minimum_distance', return_value=0.0):
        result = unittest.TestResult()
        ModelingHost('test_exact_shape_distance_through_real_native_tool_route').run(result)
        assert result.failures and not result.errors, (result.failures, result.errors)
    print('ACTUAL_HOST_MUTATION_KILLED backend_exact_distance', flush=True)
    import textwrap
    for label,method,anchor,replacement,test in [
        ('mcp_legacy_read_delegation','validate','if tool not in self.modeling_tools:','if False:',
         'test_mcp_modeling_reader_preserves_validated_legacy_reads'),
        ('mcp_export_close_retires_authority','close','self._workflow.close()','pass',
         'test_mcp_export_close_and_document_switch_prevent_late_file_writes'),
    ]:
        source=textwrap.dedent(inspect.getsource(getattr(ai_modeling.ModelingReader,method)))
        assert source.count(anchor)==1
        namespace=dict(ai_modeling.__dict__)
        exec(compile(source.replace(anchor,replacement,1),'<mcp-boundary-mutation>','exec'),namespace)
        with patch.object(ai_modeling.ModelingReader,method,namespace[method]):
            result=unittest.TestResult()
            ModelingHost(test).run(result)
            assert result.failures and not result.errors,(label,result.failures,result.errors)
        print('ACTUAL_HOST_MUTATION_KILLED',label,flush=True)


def clock_geometry_evidence(app):
    """Actual OCCT faces and point classification, not names or provider prose."""
    import math
    import itertools
    from narwhal3d import bridge
    from narwhal3d.kernel import occt_backend as occt
    shapes = [bridge._occt_operand(o.Geometry) for o in app.model.file.Objects]
    assert shapes and all(s is not None and occt.is_airtight(s) for s in shapes)
    from OCP.TopExp import TopExp_Explorer
    from OCP.TopAbs import TopAbs_FACE, TopAbs_IN
    from OCP.TopoDS import TopoDS
    from OCP.BRepAdaptor import BRepAdaptor_Surface
    from OCP.GeomAbs import GeomAbs_Cylinder
    from OCP.BRepClass3d import BRepClass3d_SolidClassifier
    from OCP.gp import gp_Pnt
    tol = app.model.absolute_tolerance()
    cylinders = []
    for shape in shapes:
        exp = TopExp_Explorer(shape, TopAbs_FACE)
        while exp.More():
            face = TopoDS.Face(exp.Current())
            surf = BRepAdaptor_Surface(face)
            if surf.GetType() == GeomAbs_Cylinder:
                cyl = surf.Cylinder()
                if abs(cyl.Axis().Direction().Z()) > 0.999999:
                    lo, hi = occt.tight_bbox(face)
                    loc = cyl.Location()
                    cylinders.append(dict(x=loc.X(), y=loc.Y(), radius=cyl.Radius(), low=lo[2], high=hi[2]))
            exp.Next()
    def inside(x, y, z):
        return any(BRepClass3d_SolidClassifier(s, gp_Pnt(x,y,z), tol).State() == TopAbs_IN for s in shapes)
    raised = [c for c in cylinders if abs(c['low']-12)<tol and c['high']>12+tol]
    assert 12 <= len(raised) <= 20, ('raised_marker_faces', cylinders)
    ring = None
    for group in itertools.combinations(raised, 12):
        cx = sum(c['x'] for c in group)/12
        cy = sum(c['y'] for c in group)/12
        radii = [math.hypot(c['x']-cx,c['y']-cy) for c in group]
        if min(radii)<tol or max(radii)-min(radii)>tol: continue
        angles = sorted(math.atan2(c['y']-cy,c['x']-cx) for c in group)
        gaps = [(angles[(i+1)%12]-angles[i])%(2*math.pi) for i in range(12)]
        if max(abs(g-math.pi/6) for g in gaps)>0.001: continue
        if not all(inside(c['x'],c['y'],6) for c in group): continue
        ring = dict(center=[cx,cy], radius=sum(radii)/12, count=12)
        break
    assert ring, ('no_supported_12_marker_ring', cylinders)
    cx, cy = ring['center']
    bores = [c for c in cylinders if math.hypot(c['x']-cx,c['y']-cy)<tol and abs(c['low'])<tol and abs(c['high']-12)<tol]
    assert bores and all(not inside(cx,cy,z) for z in [tol*2,6,12-tol*2]), ('missing_through_bore', cylinders)
    return dict(markers=ring, through_bore=bores, plate_thickness=12,
                method='exact_cylindrical_faces_and_solid_point_classification', visual_quality_evaluated=False)


def real_provider_smoke():
    """Opt-in local provider run, distinct from the deterministic tests above."""
    import os, json, time
    from narwhal3d import ai_transport
    from narwhal3d.automation_tools import ApplicationReader
    case = ModelingHost('test_smooth_outline_and_volumetric_composition')
    case.setUp()
    out = Path(tempfile.mkdtemp(prefix='narwhal-real-modeling-'))
    trace = []
    try:
        case.state.provider = base.ai.set_provider('openai_compatible', 'qwen/qwen3.8-27b', 'http://127.0.0.1:1234/v1', credential_env='LM_STUDIO_API_KEY')
        # Rebind and then obtain explicit Build authority in this disposable test.
        case.w._exchange(dict(op='reset', binding=case.w._binding(DOC)))
        case.w.modeling_exchange('modeling_mode', DOC, mode='build')
        design = 'selected' if '--real-selected' in sys.argv else ('3d' if '--real-3d' in sys.argv else ('clock' if '--real-clock' in sys.argv else '2d'))
        if design == 'selected':
            from narwhal3d import bridge
            profile = bridge.make_interpolated_curve([[-30,0,0],[-10,20,0],[20,15,0],[30,-10,0],[-10,-15,0]], degree=3, closed=True)
            case.ctx.undo.begin('Owned selected-outline fixture')
            oid, name = case.ctx.add_geometry(profile, 'Selected outline')
            case.ctx.undo.end()
            case.ctx.select_by_names([name])
        prompt = {'2d':'Make a whale in 2D.', '3d':'Make a 3D whale with a volumetric body, tail flukes, flippers and eyes. A multi-object exact-solid assembly is acceptable; do not claim it is one unified solid.',
                  'clock':'Make a whale-shaped clock face, 12 mm thick, with 12 hour markers and a center hole for the clock spindle.',
                                    'selected':'Turn this selected outline into a 12 mm thick part.'}[design]
        prompt += ' Choose reasonable dimensions in millimeters. Actually build with narwhal_model, inspect the results, and finish. Do not merely describe or plan it.'
        reader = ApplicationReader(case.app, 'test')
        if design == 'selected':
            selected = reader.read('narwhal.selection_summary', {})
            assert any(str(row.get('object_id', row.get('id'))) == str(oid) for row in selected['objects']), selected
        def drive(text, phase):
            for turn in range(24):
                prepared = case.w.prepare(DOC, user_text=text if turn == 0 else None, continuation=turn > 0, timeout_ms=300_000,
                    context={'workspace':reader.read('narwhal.workspace', {}), 'selection':reader.read('narwhal.selection_summary', {})} if turn == 0 else None)
                started = time.monotonic()
                receipt = ai_transport.send_turn(prepared, os.environ)
                outcome = case.w.finish(receipt, DOC)
                trace.append(dict(phase=phase, turn=turn, elapsed=time.monotonic()-started, outcome=outcome))
                (out / 'trace.json').write_text(json.dumps(trace, indent=2))
                print('REAL_PROVIDER_TURN', phase, turn, outcome['status'], 'objects', case.m.object_count(), flush=True)
                if outcome['status'] == 'completed':
                    return
                if outcome['status'] != 'tool_calls':
                    raise AssertionError(outcome)
                results = []
                for call in outcome['response']['tool_calls']:
                    if call['name'] == 'narwhal_model':
                        descriptor = case.w.modeling_exchange('stage_modeling', DOC, owner=outcome['token'], call_id=call['id'], context=ai_modeling.context(case.app, DOC))
                        result = (descriptor['result'] if descriptor['status'] == 'modeling_rejected' else
                                  ai_modeling.publish(case.app, case.w, descriptor, DOC, lambda: None))
                    else:
                        if call['name'] == 'narwhal_capture_view':
                            case.w._exchange(dict(op='decide_visual',token=outcome['token'],binding=case.w._binding(DOC),call_id=call['id'],allow=False))
                        result = case.w.read_tool_result(outcome['token'], call['id'], reader, DOC)
                    results.append(result)
                trace[-1]['results'] = results
                case.w.record_results(outcome['token'], results, DOC)
                (out / 'trace.json').write_text(json.dumps(trace, indent=2))
            raise AssertionError(('provider_budget_exhausted', str(out)))
        drive(prompt, 'build')
        if design == 'selected':
            before = [ai_modeling.inspect_object(case.app, str(o.Attributes.Id)) for o in case.m.file.Objects]
            solids = [m for m in before if m['airtight']]
            assert len(solids)==1 and abs(solids[0]['bounds'][1][2]-solids[0]['bounds'][0][2]-12)<0.01, before
            (out / 'before_edit.json').write_text(json.dumps(before, indent=2))
            target = solids[0]['object_id']
            count = case.m.object_count()
            drive('Make that part 18 mm thick instead. Replace the current solid, preserving its identity; do not make a duplicate.', 'followup')
            after = ai_modeling.inspect_object(case.app, target)
            assert after['airtight'] and abs(after['bounds'][1][2]-after['bounds'][0][2]-18)<0.01, after
            assert case.m.object_count()==count
            drive('Undo that last change.', 'undo')
            undone = ai_modeling.inspect_object(case.app, target)
            assert abs(undone['bounds'][1][2]-undone['bounds'][0][2]-12)<0.01, undone
        measurements = [ai_modeling.inspect_object(case.app, str(o.Attributes.Id)) for o in case.m.file.Objects]
        (out / 'measurements.json').write_text(json.dumps(measurements, indent=2))
        if design == '2d':
            assert any(m.get('closed') and m.get('planar') and m.get('degree', 0) >= 3 for m in measurements), measurements
            assert not any(m['solid'] for m in measurements), measurements
            from narwhal3d import bridge
            import rhino3dm as r3
            outlines = [o.Geometry for o in case.m.file.Objects if isinstance(o.Geometry, r3.Curve) and o.Geometry.IsClosed]
            silhouette = max(outlines, key=lambda c: (c.GetBoundingBox().Max.X-c.GetBoundingBox().Min.X)*(c.GetBoundingBox().Max.Y-c.GetBoundingBox().Min.Y))
            downstream = bridge.extrude_curve(silhouette,1,direction=[0,0,1],solid=True)
            assert ai_modeling.inspect_geometry(downstream,case.m.absolute_tolerance())['airtight'], 'closed outline is not a usable planar manufacturing profile'
        else:
            assert any(m['airtight'] and m.get('volume',0)>0 for m in measurements), measurements
            if design == 'clock':
                evidence = clock_geometry_evidence(case.app)
                (out / 'clock_features.json').write_text(json.dumps(evidence, indent=2))
        assert len(measurements) >= (1 if design == 'clock' else 2), measurements
        assert case.m.save(str(out / 'whale.3dm'))
        print('REAL_PROVIDER_CREATED', design, str(out), 'objects', len(measurements), flush=True)
        print('REAL_PROVIDER_LIMIT: no automated recognizability or visual-quality claim', flush=True)
    finally:
        case.doCleanups()


if __name__ == '__main__':
    if '--real-provider' in sys.argv:
        real_provider_smoke()
        raise SystemExit(0)
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(ModelingHost)
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    if not result.wasSuccessful():
        raise RuntimeError('actual host modeling failed')
    if '--mutations' in sys.argv:
        host_mutations()
        restored = unittest.TextTestRunner(verbosity=1).run(unittest.defaultTestLoader.loadTestsFromTestCase(ModelingHost))
        if not restored.wasSuccessful():
            raise RuntimeError('restored actual host modeling failed')
    print('AI_MODELING_HOST_PASS', flush=True)
