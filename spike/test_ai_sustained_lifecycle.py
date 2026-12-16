#!/usr/bin/env python3
"""NEXT-RELEASE native lifecycle regressions; inspect outgoing payloads, no HTTP/GUI."""
import argparse
from contextlib import contextmanager
import json
from pathlib import Path
import unittest

import test_ai_workflow as base
from test_ai_responses import response, message, reasoning, function

LIBRARY = None
DOC = '00000000000000000000000000000001'
PROVIDERS = ('openai', 'openai_compatible', 'anthropic', 'openai_responses')


@contextmanager
def session(provider):
    state = base.ai.AssistantState(provider=base.ai.set_provider(provider,'fixture',credential_env='TEST_KEY'))
    with base.ai.WorkflowSession(state,DOC,allow_reads=True,library_path=LIBRARY) as workflow:
        yield state,workflow


def finish(workflow, prepared, provider, text='prior-answer-canary', calls=(), opaque='opaque-replay-canary'):
    if provider == 'openai_responses':
        items=[reasoning(opaque),message(text)]
        items.extend(function(cid,'item-'+cid,name,json.dumps(args)) for cid,name,args in calls)
        data=response(*items)
    else:
        data=base.payload(provider,text,calls)
    return workflow.finish(base.http.TurnTransportResult(prepared.data['token'],raw=json.dumps(data)),DOC)


def box_context():
    return dict(document_session=DOC,layer_id='00000000-0000-0000-0000-000000000002',
                units='Millimeters',tolerance=.01,layer_available=True,command_idle=True,undo_ready=True)


class LifecycleTests(unittest.TestCase):
    def test_06_transport_malformed_bytes_and_late_shutdown_never_publish(self):
        for provider in PROVIDERS:
            for raw,code in ((b'\xff','invalid_utf8'),(b'x'*524289,'response_too_large')):
                with self.subTest(provider=provider,code=code), session(provider) as (_state,w):
                    p=w.prepare(DOC,user_text='abandoned-user-canary')
                    response_fixture=base.Response(raw)
                    receipt=base.http.send_turn(p,{'TEST_KEY':'fixture-key'},opener=lambda *_a,**_k:response_fixture)
                    self.assertEqual(receipt.failure,code)
                    self.assertIsNone(receipt.raw)
                    self.assertTrue(response_fixture.closed)
                    self.assertEqual(w.finish(receipt,DOC)['status'],'transport_failed')
                    fresh=w.prepare(DOC,user_text='fresh-only')
                    self.assertTrue('abandoned-user-canary' not in json.dumps(fresh.data['body']))
                    w.close()
                    self.assertEqual(w.finish(receipt,DOC)['status'],'stale')

    def test_08_wrappers_reach_native_policy_and_surface_refusals(self):
        # Policy cases are Rust tests beside the crate; this pins only the Python binding.
        refused=base.ai.WorkflowUnavailable
        with session('openai_responses') as (_state,w):
            p=w.prepare(DOC,user_text='box')
            args={'origin':[0,0,0],'size':[2,2,2]}
            token=finish(w,p,'openai_responses',calls=[('box','narwhal_create_box',args)])['token']
            proposal=w.propose_box(token,'box',DOC,box_context())['proposal']
            with self.assertRaises(refused):
                w.read_tool_result(token,'box',None,DOC)
            approved=w.decide_box(proposal,DOC,box_context(),accepted=True)
            self.assertEqual((approved['status'],approved['arguments']),('approved_box',args))
            with self.assertRaises(refused):
                w.decide_box(proposal,DOC,box_context(),accepted=True)
            step=dict(id='read',depends_on=[],inputs=[],verify=[dict(kind='object_count',count=1)],
                expected=dict(kind='metadata',count=1),
                action=dict(operation='read',arguments=dict(tool='narwhal.workspace',arguments={})))
            plan=dict(version=1,goal='Inspect',units='Millimeters',intent='advice',questions=[],steps=[step])
            self.assertIs(w.validate_plan(plan)['approved'],False)
            with self.assertRaisesRegex(refused,'plan_dependency'):
                w.validate_plan(dict(plan,steps=[dict(step,depends_on=['read'])]))
            review=dict(owner=token,review_id=1,call_id='box')
            with self.assertRaisesRegex(refused,'accepted_review_call_required'):
                w.record_review_publication(review,dict(outcome='failed',reason='rolled_back'),DOC)
            handle=w._handle
            w.close()
            w._handle=handle
            with self.assertRaisesRegex(refused,'unknown_session'):
                w.public_workflow_state()
            w._handle=0

    def test_10_prepared_recipient_cannot_follow_later_config_mutation(self):
        with session('openai_responses') as (state,w):
            prepared=w.prepare(DOC,user_text='private recipient-bound context')
            original=prepared.data['binding']['config']['endpoint']
            state.provider.__dict__['endpoint']='https://other.invalid/v1'
            sent=[]
            receipt=base.http.send_turn(prepared,{'TEST_KEY':'fixture-only'},opener=lambda request,timeout: sent.append(request.full_url) or base.Response(b'{}'))
            self.assertTrue(not sent or sent==[original+'/responses'],'prepared data escaped to another recipient')
        with session('openai_responses') as (_state,w):
            prepared=w.prepare(DOC,user_text='private')
            prepared.config.__dict__['endpoint']='https://other.invalid/v1'
            sent=[]
            receipt=base.http.send_turn(prepared,{'TEST_KEY':'fixture-only'},opener=lambda request,timeout: sent.append(request.full_url) or base.Response(b'{}'))
            self.assertEqual(sent,[],'changed prepared route must be refused before HTTP')
            self.assertEqual(receipt.failure,'request_scope_changed')
            outcome=w.finish(receipt,DOC)
            self.assertEqual(outcome['code'],'request_scope_changed')
            self.assertEqual(outcome['diagnostic']['category'],'stale_context')



if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--library',type=Path,required=True)
    p.add_argument('--test',choices=unittest.defaultTestLoader.getTestCaseNames(LifecycleTests))
    a=p.parse_args();LIBRARY=a.library.resolve()
    suite=unittest.TestSuite([LifecycleTests(a.test)]) if a.test else unittest.defaultTestLoader.loadTestsFromTestCase(LifecycleTests)
    result=unittest.TextTestRunner(verbosity=2).run(suite)
    raise SystemExit(not result.wasSuccessful())
