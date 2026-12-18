"""Actual AppState + unchanged consumer function bodies (headless, NOT GUI acceptance)."""
import ast
import gc
import hashlib
import importlib
import os
from pathlib import Path

import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType('narwhal3d')
pkg.__path__ = [str(ROOT / 'narwhal3d')]
sys.modules['narwhal3d'] = pkg
state = importlib.import_module('narwhal3d.state')
cmdbar = importlib.import_module('narwhal3d.cmdbar')
native = importlib.import_module('narwhal3d.native_transcript')


def function(path, name, namespace):
    tree = ast.parse(path.read_text())
    node = next(n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == name)
    exec(compile(ast.Module(body=[node], type_ignores=[]), str(path), 'exec'), namespace)
    return namespace[name]


class BuildLabelTests(unittest.TestCase):
    def test_build_label_reads_files_never_a_host_program(self):
        import json, os, tempfile
        with tempfile.TemporaryDirectory() as root, \
                patch('subprocess.run', side_effect=AssertionError('host program')):
            ns = dict(os=os, _ROOT=root)
            function(ROOT / 'narwhal3d/ui.py', '_checkout_head', ns)
            label = function(ROOT / 'narwhal3d/ui.py', 'build_label', ns)
            git = os.path.join(root, '.git')
            os.makedirs(os.path.join(git, 'refs/heads'))
            with open(os.path.join(git, 'HEAD'), 'w') as handle:
                handle.write('ref: refs/heads/main\n')
            with open(os.path.join(git, 'packed-refs'), 'w') as handle:
                handle.write('# pack\n' + 'ab' * 20 + ' refs/heads/main\n')
            self.assertEqual(label(), 'abababab (source checkout)')
            with open(os.path.join(git, 'refs/heads/main'), 'w') as handle:
                handle.write('cd' * 20 + '\n')
            self.assertEqual(label(), 'cdcdcdcd (source checkout)')
            os.makedirs(os.path.join(root, 'packaging'))
            with open(os.path.join(root, 'packaging/release-manifest.json'), 'w') as handle:
                json.dump({'identity': {'version': '0.4.1', 'source_revision': 'ef' * 20}}, handle)
            self.assertEqual(label(), '0.4.1 efefefef')


class ConsumerTests(unittest.TestCase):
    def setUp(self):
        self.st = state.AppState()
        self.addCleanup(self.st.history.close)
        self.assertIsNotNone(self.st.history._native)

    def test_real_state_initialization_log_and_new_model(self):
        st = self.st
        owner, handle = st.history, st.history._native.reply.handle
        for i in range(205): st.history.append(f'> {i}\n')
        self.assertEqual(len(st.history), 205) # direct append is NOT capped
        st.log('log')
        self.assertEqual(st.history[:], [f'> {i}\n' for i in range(6, 205)] + ['log'])
        st.set_model(state.NarwhalModel())
        self.assertIs(st.history, owner)
        self.assertEqual(st.history._native.reply.handle, handle)
        self.assertEqual(st.history[-1], 'log')
        other = state.AppState()
        self.addCleanup(other.history.close)
        self.assertEqual(len(other.history), 0)
        self.assertNotEqual(other.history._native.reply.handle, handle)

    def test_state_lease_preserves_all_other_ast(self):
        # Golden normalized AST digest measured from 50267dd6 before retirement.
        # Retains whole-file lease coverage without requiring Git/retired source.
        # Re-pinned once, deliberately: NEVER_REPEAT (Undo/Redo/Delete never become the
        # repeat target) was added to state.py at the user's request. Re-pinned again
        # for #204/#206: name resolution and the command-line policy (start_command,
        # feed_line, nesting, cancel) moved to native/command_core and state.py now only
        # performs the native controller's actions. Re-pinned for A1 native object
        # bindings: set_model now has the published document claim its exact-master
        # bindings (and returns them to the restored document on rollback). Re-pinned
        # for #56: CLEAR on STOP calls active_command.on_cancel() so FilletEdge and
        # ChamferEdge preserve PreviousEdgeSelection on cancel. Re-pinned for #825:
        # set_model resets the native grip-visibility id table at the document
        # lifecycle boundary. Re-pinned for A1 step 5: AppState.__setattr__ designates
        # the published document and set_model claims bindings through the native-owned
        # model.claim_bindings (Python keeps no binding owner). Any OTHER change still
        # fails here.
        tree = ast.parse((ROOT / 'narwhal3d/state.py').read_text())
        def normalized(tree):
            tree.body = [n for n in tree.body if not (isinstance(n, ast.ImportFrom) and n.module == 'command_transcript')]
            cls = next(n for n in tree.body if isinstance(n, ast.ClassDef) and n.name == 'AppState')
            init = next(n for n in cls.body if isinstance(n, ast.FunctionDef) and n.name == '__init__')
            def history_assignment(n):
                targets = n.targets if isinstance(n, ast.Assign) else [n.target] if isinstance(n, ast.AnnAssign) else []
                return any(isinstance(t, ast.Attribute) and t.attr == 'history' for t in targets)
            init.body = [n for n in init.body if not history_assignment(n)]
            return ast.dump(tree, include_attributes=False)
        self.assertEqual(hashlib.sha256(normalized(tree).encode()).hexdigest(),
                         '22fd2cd0746ea843beee20c5de883810f0d7d536db4253843baf0763395f611e')

    def test_visible_completion_and_recent_bug_context(self):
        st = self.st
        st.history.append_many([f'line{i}' for i in range(220)])
        self.assertEqual(cmdbar.visible_history(st.history, 3), ['line217', 'line218', 'line219'])
        self.assertEqual(cmdbar.visible_history(st.history, 0), [])
        ns = dict(app_state=st, selected_display_names=lambda: [], active_pane_area=lambda: None,
                  _view3d_areas=lambda: [], _ROOT=str(ROOT), build_label=lambda: 'test-build', bpy=types.SimpleNamespace(context=types.SimpleNamespace(window=None)))
        context = function(ROOT / 'narwhal3d/ui.py', '_bug_context', ns)
        rows, _ = context()
        self.assertEqual(dict(rows)['Build'], 'test-build')
        self.assertEqual(dict(rows)['Recent command line (oldest first)'], [f'line{i}' for i in range(205, 220)])

    def test_completion_overlay_drives_the_native_snapshot(self):
        """#362: the real ui.py overlay functions over the Rust completion snapshot."""
        layout_mod = importlib.import_module('narwhal3d.native_completion_layout')
        names = ['Circle', 'Cone', None, 'Cylinder', None]
        geom = [(100, 900, 260, 16 * 8)]
        ns = dict(app_state=self.st, cmdbar=types.SimpleNamespace(LINE_H=16),
                  native_completion_layout=layout_mod, COMPLETION_OVERLAY_MAX_ROWS=12,
                  _completion_names_for=lambda st: list(names),
                  _completion_overlay_geometry=lambda: geom[0],
                  _completion_draw_layout=None, _completion_key_layout=None,
                  _completion_index=0, _completion_overlay_snap=None)
        for name in ('_publish_completion_overlay', '_completion_layouts', '_completion_rows_now',
                     '_selected_completion', 'completion_overlay_at', 'completion_overlay_in_box'):
            function(ROOT / 'narwhal3d/ui.py', name, ns)
        self.assertEqual(ns['_selected_completion'](self.st), 'Circle')
        snap = ns['_completion_rows_now'](self.st)
        self.assertEqual(snap.visible_rows, 4)          # trailing divider trimmed in Rust
        self.assertEqual(snap.step(0, 1), 1)
        self.assertEqual(snap.step(1, 1), 3)            # Down steps over the divider
        self.assertEqual(snap.step(3, 1), 3)            # and stops at the end
        ns['_completion_index'] = 2                     # a stored index on the divider
        self.assertEqual(ns['_selected_completion'](self.st), 'Cylinder')
        ns['_completion_overlay_snap'] = ns['_publish_completion_overlay'](ns['_completion_layouts']()[0], self.st)
        at, box = ns['completion_overlay_at'], ns['completion_overlay_in_box']
        self.assertEqual(at(150, 900 - 16 * 2 + 1), 'Cone')
        self.assertIsNone(at(150, 900 - 16 * 3 + 1))   # the divider row
        self.assertTrue(box(150, 900 - 16 * 3 + 1))
        self.assertIsNone(at(361, 899))
        self.assertFalse(box(361, 899))
        # a key-press publish must not invalidate the drawn revision clicks read
        ns['_completion_rows_now'](self.st)
        self.assertEqual(at(150, 899), 'Circle')
        geom[0] = (100, 900, 260, 16 * 2)               # a short pane: two rows fit
        self.assertEqual(ns['_completion_rows_now'](self.st).visible_rows, 2)
        names[:] = []
        self.assertIsNone(ns['_completion_rows_now'](self.st))
        self.assertIsNone(ns['_selected_completion'](self.st))

    def test_unchanged_recall_body_and_direct_ui_edge_append(self):
        st = self.st
        st.history.append_many(['> First', 'output', '> Last', 'tail'])
        tree = ast.parse((ROOT / 'narwhal3d/ui.py').read_text())
        target = None
        for node in ast.walk(tree):
            # The Up-arrow branch is selected by the Rust console route (#211), not the raw event.
            if isinstance(node, ast.If) and ast.unparse(node.test) == 'console.action == shell_input.UP':
                if any(isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id == 'prev' for t in n.targets) for n in node.body):
                    target = node
                    break
        self.assertIsNotNone(target)
        start = next(i for i, n in enumerate(target.body) if isinstance(n, ast.Assign) and isinstance(n.targets[0], ast.Name) and n.targets[0].id == 'prev')
        body = target.body[start:start+2]
        exec(compile(ast.Module(body=body, type_ignores=[]), 'ui:unchanged-recall-body', 'exec'),
             dict(st=st, self=types.SimpleNamespace(_redraw=lambda: None), _set_completion_index=lambda i: None))
        self.assertEqual(st.input_buffer, 'Last')
        self.assertEqual(st.history.last_command(), st.input_buffer)
        ns = dict(coords=types.SimpleNamespace(format_world=lambda p: '1,2,3'))
        ui_append = function(ROOT / 'narwhal3d/ui.py', '_feed_constrained_point', ns)
        fed = []
        ui_append(types.SimpleNamespace(history=st.history, feed_line=fed.append), (1, 2, 3))
        self.assertEqual(st.history[-1], '> 1,2,3')
        edge_st = types.SimpleNamespace(history=st.history, input_buffer='4.5', feed_line=fed.append,
            active_command=types.SimpleNamespace(handle_input_active=lambda: True))
        ns = dict(_drag=None, _numeric=None, _ui=lambda: types.SimpleNamespace(app_state=edge_st), _drop_drag=lambda: None)
        event = function(ROOT / 'narwhal3d/edge_handles.py', 'handle_event', ns)
        self.assertTrue(event(types.SimpleNamespace(type='RET', value='PRESS')))
        self.assertEqual(st.history[-1], '> 4.5')
        self.assertEqual(fed, ['1,2,3', '4.5'])

    def test_appstate_collection_releases_owner(self):
        import weakref
        transient = state.AppState()
        handle = transient.history._native.reply.handle
        ref = weakref.ref(transient.history._native)
        del transient
        gc.collect()
        self.assertIsNone(ref())
        self.assertEqual(native.library().narwhal_transcript_close(handle), 2)


if __name__ == '__main__':
    unittest.main()
