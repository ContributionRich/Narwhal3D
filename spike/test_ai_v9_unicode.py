#!/usr/bin/env python3
"""Assistant chat routing through the real ui.py modal and the Rust modal plan.

The AI field's keyboard decisions now live in native/ui_core (routing.rs); this
drives NARWHAL_OT_command_input.modal (AST-extracted by test_shell_input's
ModalTrace harness) with injected event objects and records ai_panel_key calls.
"""
import importlib.util
from pathlib import Path
from types import SimpleNamespace as NS
import unittest

HARNESS_PATH = Path(__file__).resolve().with_name('test_shell_input.py')
_spec = importlib.util.spec_from_file_location('_ai_unicode_shell_harness', HARNESS_PATH)
harness = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(harness)
MUTANT = False
CHAR_SOURCE = 'ch = event.unicode if code == 17 else event.ascii'


def shell():
    if not MUTANT:
        return harness.load()
    assert harness.SOURCE_TEXT.count(CHAR_SOURCE) == 1, 'mutation anchor moved'
    original = harness.SOURCE_TEXT
    harness.SOURCE_TEXT = original.replace(CHAR_SOURCE, 'ch = event.ascii')
    try:
        return harness.load()
    finally:
        harness.SOURCE_TEXT = original


class UnicodeRouting(unittest.TestCase):
    def route(self, *events, clipboard='disposable'):
        calls = []
        live = dict(_ai={'state': NS(focus=True, extra={})}, ai_panel_open=lambda: True,
                    ai_panel_key=lambda *args, **kwargs: calls.append((args, kwargs)))
        trace = harness.ModalTrace('run_modal')
        trace.shell = shell()
        out, _ = trace.run_modal(harness._State(), *events, clipboard=clipboard, **live)
        return out, calls

    def test_unicode_and_modifier_routing(self):
        for char in ('a', 'Ω', '🙂', '界'):
            with self.subTest(char=char):
                out, calls = self.route(harness.event(
                    'A', unicode=char, ascii=char if char.isascii() else ''))
                self.assertEqual(out, ['RUNNING_MODAL'])
                self.assertEqual(calls, [(('char', char), {'shift': False})])
        out, calls = self.route(harness.event('A', unicode='界', ctrl=True))
        self.assertEqual([c[0][0] for c in calls], ['select_all'])
        out, calls = self.route(harness.event('V', unicode='v', ctrl=True))
        self.assertEqual(calls, [(('paste', 'disposable'), {'shift': False})])
        out, calls = self.route(harness.event('V', unicode='v', alt=True))
        self.assertEqual(calls, [], 'Alt+V must not type into the assistant')

        for key in ('RET', 'NUMPAD_ENTER'):
            for ctrl, shift, alt, oskey, repeat, expected in (
                (False, False, False, False, False, 'submit'),
                (False, True, False, False, False, 'enter'),
                (True, False, False, False, False, 'submit'),
                (True, True, False, False, False, None),
                (False, False, True, False, False, None),
                (False, False, False, True, False, None),
                (False, False, False, False, True, None),
                (False, True, False, False, True, 'enter'),
            ):
                with self.subTest(key=key, ctrl=ctrl, shift=shift, alt=alt,
                                  oskey=oskey, repeat=repeat):
                    out, calls = self.route(harness.event(
                        key, unicode='\r', ctrl=ctrl, shift=shift, alt=alt, oskey=oskey,
                        is_repeat=repeat))
                    self.assertEqual(out, ['RUNNING_MODAL'])
                    self.assertEqual(calls, [] if expected is None else
                                     [((expected, ''), {'shift': shift})])


if __name__ == '__main__':
    MUTANT = True
    try:
        result = unittest.TestResult()
        UnicodeRouting('test_unicode_and_modifier_routing').run(result)
        assert result.failures and not result.errors, (result.failures, result.errors)
        print('KILLED ASCII-only assistant routing mutant')
    finally:
        MUTANT = False
    unittest.main(verbosity=2)
