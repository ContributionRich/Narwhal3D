"""Pure console tests: python3 -B spike/test_shell_input.py [--mutations].

Compile fresh source (including TextField) without package __init__, Blender,
GUI or bytecode caches. Mutations run only in memory, never in the shared tree.
Routing decisions are Rust (native/ui_core routing_tests.rs); ModalTrace runs the
real ui.py command-line modal body, AST-extracted, against recording stubs.
"""
import ast
import builtins
from functools import lru_cache
import io
from pathlib import Path
import sys
from types import ModuleType, SimpleNamespace as NS
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1] / "narwhal3d"
SOURCE = ROOT / "shell_input.py"
SOURCE_TEXT = SOURCE.read_text()


def load():
    package = ModuleType("_shell_input_tests")
    package.__path__ = []
    field = ModuleType(package.__name__ + ".textfield")
    field.__file__ = str(ROOT / 'textfield.py')
    shell = ModuleType(package.__name__ + ".shell_input")
    shell.__package__ = package.__name__
    modules = {module.__name__: module for module in (package, field, shell)}
    with patch.dict(sys.modules, modules):
        exec(compile((ROOT / "textfield.py").read_text(),
                     str(ROOT / "textfield.py"), "exec"), field.__dict__)
        exec(compile(SOURCE_TEXT, str(SOURCE), "exec"), shell.__dict__)
    return shell


def event(key="A", **kw):
    values = dict(type=key, value="PRESS", unicode="", ascii="",
                  ctrl=False, shift=False, alt=False, oskey=False)
    values.update(kw)
    return NS(**values)


class ShellInputTests(unittest.TestCase):
    def setUp(self):
        self.shell = load()
        self.text = "abcd"
        self.field = self.shell.sync(self.text)
        self.clipboard = "keep"

    def press(self, key="A", **kw):
        result = self.shell.handle(event(key, **kw), self.text, self.clipboard)
        self.assertIsNotNone(result)
        self.assertIs(result["consumed"], True)
        self.text = result["text"]
        if "clipboard" in result:
            self.clipboard = result["clipboard"]
        self.assertIs(self.shell.sync(self.text), self.field)
        return result

    def state(self):
        return self.field.text, self.field.caret, self.field.selection()

    def test_initial_and_unchanged_sync(self):
        self.assertEqual(self.state(), ("abcd", 4, None))
        self.assertFalse(self.field.multiline)
        self.field.set_caret(1, select=True)
        for _ in range(3):
            self.assertIs(self.shell.sync("abcd"), self.field)
            self.assertEqual(self.state(), ("abcd", 1, (1, 4)))

    def test_external_replacement_resets_once_even_same_length(self):
        self.field.select_all()
        self.shell.sync("wxyz")
        self.assertEqual(self.state(), ("wxyz", 4, None))
        self.field.set_caret(2, select=True)
        self.shell.sync("wxyz")
        self.assertEqual(self.state(), ("wxyz", 2, (2, 4)))
        self.shell.sync("")
        self.assertEqual(self.state(), ("", 0, None))

    def test_normalized_external_text_matches_once(self):
        raw = "a\r\nb\tc\x00"
        self.shell.sync(raw)
        self.assertEqual(self.field.text, "a b c")
        self.field.set_caret(1, select=True)
        self.shell.sync(raw)
        self.assertEqual(self.state(), ("a b c", 1, (1, 5)))

    def test_middle_insert_echo_preserves_caret(self):
        self.press("LEFT_ARROW")
        self.press("X", unicode="X")
        self.assertEqual(self.state(), ("abcXd", 4, None))
        self.press("Y", unicode="Y")
        self.assertEqual(self.state(), ("abcXYd", 5, None))

    def test_handle_syncs_external_text_before_edit(self):
        self.field.select_all()
        result = self.shell.handle(event("LEFT_ARROW"), "other", "")
        self.assertEqual(result, {"text": "other", "consumed": True})
        self.assertEqual(self.state(), ("other", 4, None))
        self.shell.sync("other")
        self.assertEqual(self.field.caret, 4)

    def test_shift_arrows_extend_reverse_and_collapse(self):
        self.press("LEFT_ARROW", shift=True)
        self.press("LEFT_ARROW", shift=True)
        self.assertEqual(self.state(), ("abcd", 2, (2, 4)))
        self.press("RIGHT_ARROW", shift=True)
        self.assertEqual(self.state(), ("abcd", 3, (3, 4)))
        self.press("LEFT_ARROW")
        self.assertEqual(self.state(), ("abcd", 3, None))
        self.field.set_caret(1)
        self.press("RIGHT_ARROW", shift=True)
        self.press("RIGHT_ARROW")
        self.assertEqual(self.state(), ("abcd", 2, None))

    def test_home_end_and_shift(self):
        self.field.set_caret(2)
        self.press("HOME", shift=True)
        self.assertEqual(self.state(), ("abcd", 0, (0, 2)))
        self.press("END", shift=True)
        self.assertEqual(self.state(), ("abcd", 4, (2, 4)))
        self.press("HOME")
        self.assertEqual(self.state(), ("abcd", 0, None))
        self.press("END")
        self.assertEqual(self.state(), ("abcd", 4, None))

    def test_backspace_and_delete_at_caret(self):
        self.field.set_caret(2)
        self.press("BACK_SPACE")
        self.assertEqual(self.state(), ("acd", 1, None))
        self.press("DEL")
        self.assertEqual(self.state(), ("ad", 1, None))

    def test_selection_replaced_by_typing_or_deleted(self):
        for key, chars, expected in [("X", "x", "axd"),
                                     ("BACK_SPACE", "", "ad"), ("DEL", "", "ad")]:
            with self.subTest(key=key):
                self.setUp()
                self.field.set_caret(1)
                self.field.set_caret(3, select=True)
                self.press(key, unicode=chars)
                self.assertEqual(self.state(), (expected, 2 if chars else 1, None))

    def test_boundaries_are_consumed_noops(self):
        self.press("HOME")
        self.press("LEFT_ARROW")
        self.press("BACK_SPACE")
        self.assertEqual(self.state(), ("abcd", 0, None))
        self.press("END")
        self.press("RIGHT_ARROW")
        self.press("DEL")
        self.assertEqual(self.state(), ("abcd", 4, None))
        self.text = ""
        for key in ("BACK_SPACE", "DEL", "LEFT_ARROW", "RIGHT_ARROW"):
            self.press(key)
            self.assertEqual(self.state(), ("", 0, None))

    def test_select_all_copy_and_cut(self):
        self.press("A", ctrl=True, unicode="a")
        self.assertEqual(self.state(), ("abcd", 4, (0, 4)))
        self.press("C", ctrl=True, unicode="c")
        self.assertEqual(self.clipboard, "abcd")
        self.assertEqual(self.state(), ("abcd", 4, (0, 4)))
        self.field.set_caret(1)
        self.field.set_caret(3, select=True)
        self.press("X", ctrl=True, unicode="x")
        self.assertEqual(self.clipboard, "bc")
        self.assertEqual(self.state(), ("ad", 1, None))

    def test_empty_copy_cut_preserve_clipboard(self):
        for key in ("C", "X"):
            result = self.press(key, ctrl=True)
            self.assertNotIn("clipboard", result)
            self.assertEqual(self.clipboard, "keep")
            self.assertEqual(self.state(), ("abcd", 4, None))

    def test_paste_normalization_and_selection(self):
        self.field.set_caret(1)
        self.field.set_caret(3, select=True)
        self.clipboard = "é\r\n猫\rZ\nQ\t!\x00\x1b"
        result = self.press("V", ctrl=True, unicode="v")
        self.assertNotIn("clipboard", result)
        self.assertEqual(self.state(), ("aé 猫 Z Q !d", 10, None))

    def test_empty_paste_preserves_selection(self):
        self.field.select_all()
        for self.clipboard in ("", "\x00\x1b"):
            self.press("V", ctrl=True)
            self.assertEqual(self.state(), ("abcd", 4, (0, 4)))

    def test_unicode_ascii_fallback_and_space(self):
        self.press("E", unicode="é猫", ascii="e")
        self.press("SPACE", unicode=" ")
        self.press("ONE", ascii="!")
        result = self.shell.handle(NS(type="B", value="PRESS", ascii="b"), self.text, "")
        self.assertEqual(result, {"text": "abcdé猫 !b", "consumed": True})

    def test_reserved_keys_never_consumed_even_with_printable_payload(self):
        for key in ("RET", "NUMPAD_ENTER", "TAB", "ESC", "UP_ARROW", "DOWN_ARROW"):
            for ctrl in (False, True):
                with self.subTest(key=key, ctrl=ctrl):
                    self.assertIsNone(self.shell.handle(
                        event(key, unicode="x", ctrl=ctrl), self.text, ""))
        self.assertEqual(self.state(), ("abcd", 4, None))

    def test_other_shortcuts_never_consumed(self):
        for key in ("S", "Z", "Y", "LEFT_ARROW", "RIGHT_ARROW", "HOME", "END",
                    "BACK_SPACE", "DEL"):
            self.assertIsNone(self.shell.handle(event(key, ctrl=True, unicode="s"),
                                                self.text, ""))
        for modifier in ("alt", "oskey"):
            for key in ("A", "C", "X", "V", "LEFT_ARROW", "BACK_SPACE"):
                self.assertIsNone(self.shell.handle(event(key, unicode="x", **{modifier: True}),
                                                    self.text, ""))
        self.assertEqual(self.state(), ("abcd", 4, None))

    def test_release_unknown_controls_and_repeat(self):
        for ev in (event("BACK_SPACE", value="RELEASE"),
                   event("A", value="RELEASE", unicode="a"),
                   event("MOUSEMOVE", value="NOTHING"), event("F1"),
                   event(unicode="\x01"), event(unicode="\n"), event(unicode="\t")):
            self.assertIsNone(self.shell.handle(ev, self.text, ""))
        self.assertEqual(self.state(), ("abcd", 4, None))
        self.press("A", unicode="a", is_repeat=True)
        self.assertEqual(self.state(), ("abcda", 5, None))


UI = ROOT / "ui.py"


class _Stub:
    """Any host helper: callable -> None, falsy, empty, attribute -> another stub."""
    def __call__(self, *a, **k):
        return None

    def __getattr__(self, name):
        return _Stub()

    def __bool__(self):
        return False

    def __iter__(self):
        return iter(())


class _Globals(dict):
    def __missing__(self, name):
        return getattr(builtins, name) if hasattr(builtins, name) else _Stub()


class _State:
    def __init__(self, text="", active=None, last="Line"):
        self.input_buffer, self.active_command, self.last_command = text, active, last
        self.history, self.calls = [], []
        self.ctx = _Stub()

    def __getattr__(self, name):  # feed_line / start_command / log / ...
        return lambda *a, **k: self.calls.append((name,) + a)


@lru_cache(maxsize=1)
def _ui_tree():
    return ast.parse(UI.read_text())


def modal_namespace(shell, st, focused=False, pkg_attrs=None, **live):
    tree = _ui_tree()
    wanted = {"_console_bits", "_repeat_last_from_space", "_modal_owner_bits"}
    nodes = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in wanted]
    cls = next(n for n in tree.body if isinstance(n, ast.ClassDef)
               and n.name == "NARWHAL_OT_command_input")
    nodes += [n for n in cls.body if isinstance(n, ast.FunctionDef) and n.name == "modal"]
    assert len(nodes) == 4
    pkg = ModuleType("_modal_trace_pkg")
    pkg.__path__ = []
    pkg.file_commands = pkg.rebuild_popup = _Stub()
    pkg.__dict__.update(pkg_attrs or {})
    ns = _Globals(__name__="_modal_trace_pkg.ui", __package__=pkg.__name__,
                  __builtins__=__builtins__, shell_input=shell, app_state=st,
                  _console_focus=focused, _ai={"state": NS(focus=False, extra={})},
                  _bug={"state": NS(focus=False, extra={})}, _last_hover=[None],
                  COMMANDS={"Line": NS(name="Line")})
    for name in ("_sidebar_flyout_state", "_print_dialog", "_gumball_drag", "_gumball_relocate",
                 "_cp_drag", "_trim_drag", "_sel_drag", "_pending_menu", "_preview_cursor",
                 "_completion_overlay_strip"):
        ns[name] = None
    ns.update(live)
    sys.modules[pkg.__name__] = pkg
    sys.modules[ns["__name__"]] = ModuleType(ns["__name__"])
    exec(compile(ast.Module(body=nodes, type_ignores=[]), str(UI), "exec"), ns)
    return ns


class ModalTrace(unittest.TestCase):
    """ui.py NARWHAL_OT_command_input.modal with Rust routing; host helpers stubbed."""
    def run_modal(self, st, *events, focused=False, clipboard="clip", pkg_attrs=None, **live):
        ns = modal_namespace(self.shell, st, focused, pkg_attrs, **live)
        me = NS(_redraw=lambda: None, _clear_transient=lambda: None)
        ctx = NS(window_manager=NS(clipboard=clipboard), window=None)
        for e in events:
            e.mouse_x = e.mouse_y = -1
            e.is_repeat = getattr(e, "is_repeat", False)
        out = [next(iter(ns["modal"](me, ctx, e))) for e in events]
        return out, ns

    def setUp(self):
        self.shell = load()

    def test_typing_editing_and_submit(self):
        st = _State()
        out, _ = self.run_modal(st, event("L", unicode="L"), event("I", unicode="i"),
                                event("LEFT_ARROW"), event("X", unicode="x"),
                                event("BACK_SPACE"), event("RET", ascii="\r"))
        self.assertEqual(out, ["RUNNING_MODAL"] * 6)
        self.assertEqual(st.input_buffer, "")
        self.assertEqual(st.history, ["> Li"])
        self.assertEqual(st.calls, [("feed_line", "Li")])

    def test_head_routes(self):
        st = _State()
        out, _ = self.run_modal(st, event("SPACE", unicode=" "))
        self.assertEqual((out, st.calls), (["RUNNING_MODAL"], [("start_command", "Line")]))
        st = _State()
        self.run_modal(st, event("SPACE", unicode=" ", is_repeat=True))
        self.assertEqual(st.calls, [("start_command", "Line")], "held Space repeats")
        st = _State(text="Li")
        self.run_modal(st, event("SPACE", unicode=" "))
        self.assertEqual((st.input_buffer, st.calls), ("Li ", []))
        st = _State()
        self.run_modal(st, event("RET", ctrl=True))
        self.assertEqual(st.calls, [("start_command", "Line")], "empty Enter repeats")
        st = _State(text="x")
        out, _ = self.run_modal(st, event("ESC"), event("ESC", value="RELEASE"))
        self.assertEqual(out, ["RUNNING_MODAL", "PASS_THROUGH"])
        st = _State(text="Li")
        self.assertEqual(self.run_modal(st, event("TAB"))[0], ["RUNNING_MODAL"])
        self.assertEqual(st.input_buffer, "Li", "stub autocomplete accepts nothing")

    def test_tail_routes_and_document_shortcuts(self):
        st = _State(text="abc")
        out, _ = self.run_modal(st, event("BACK_SPACE", ctrl=True), event("Z", ctrl=True),
                                event("Z", ctrl=True, shift=True), event("Y", ctrl=True))
        self.assertEqual(out, ["RUNNING_MODAL"] * 4)
        self.assertEqual(st.input_buffer, "ab")
        self.assertEqual(st.calls, [("start_command", "Undo"), ("start_command", "Redo"),
                                    ("start_command", "Redo")])
        st = _State()
        out, _ = self.run_modal(st, event("DEL"), event("A", ctrl=True),
                                event("NUMPAD_ENTER"), event("MOUSEMOVE", value="NOTHING"))
        self.assertEqual(out, ["PASS_THROUGH"] * 4, "document keymap / navigation")
        out, _ = self.run_modal(st, event("A", ctrl=True), focused=True)
        self.assertEqual(out, ["RUNNING_MODAL"], "focused field owns Ctrl+A")
        st = _State()
        st.history = ["> Circle"]
        self.run_modal(st, event("UP_ARROW"))
        self.assertEqual(st.input_buffer, "Circle")
        self.run_modal(st, event("DOWN_ARROW"))
        self.assertEqual(st.input_buffer, "")
        st = _State(text="ab")
        self.run_modal(st, event("A", unicode="a", ascii="a", oskey=True))
        self.assertEqual(st.input_buffer, "aba", "MEASURED OSKEY ascii append")

    def calls(self):
        log = []

        def record(name, result=None):
            def call(*a, **k):
                log.append((name,) + a + tuple(sorted(k.items())))
                return result
            return call
        return log, record

    def test_exit_confirmation_takes_esc_before_popups(self):
        log, rec = self.calls()
        fc = NS(_exit_polling=True)
        # file_commands.py:556: a no-op returning False unless an exit is polling.
        fc.cancel_exit = lambda: fc._exit_polling and (log.append(("cancel_exit",)) or True)
        out, _ = self.run_modal(_State(), event("ESC"), pkg_attrs=dict(
            file_commands=fc, rebuild_popup=NS(handle_event=rec("popup"))))
        self.assertEqual((out, log), (["RUNNING_MODAL"], [("cancel_exit",)]))
        log.clear()
        fc._exit_polling = False  # not polling: Esc reaches popups, then the console
        out, _ = self.run_modal(_State(), event("ESC"), pkg_attrs=dict(
            file_commands=fc, rebuild_popup=NS(handle_event=rec("popup"))))
        self.assertEqual([c[0] for c in log], ["popup"])

    def test_layer_rename_outranks_ai_and_console(self):
        log, rec = self.calls()
        live = dict(layer_rename_editing=lambda: True, layer_rename_key=rec("rename"),
                    _ai={"state": NS(focus=True, extra={})}, ai_panel_open=lambda: True,
                    ai_panel_key=rec("ai"))
        st = _State(text="x")
        out, _ = self.run_modal(st, event("A", unicode="a", ascii="a"), event("RET"),
                                event("V", ctrl=True), event("UP_ARROW"), **live)
        self.assertEqual(out, ["RUNNING_MODAL"] * 4)
        self.assertEqual(log, [("rename", "char", "a", ("shift", False)),
                               ("rename", "enter", "", ("shift", False)),
                               ("rename", "paste", "clip", ("shift", False)),
                               ("ai", "up", "", ("shift", False))])
        self.assertEqual(st.input_buffer, "x", "the console never saw them")

    def test_clipboard_is_read_only_for_a_planned_paste(self):
        # Reading wm.clipboard queries the system clipboard; it must never run per event.
        log, rec = self.calls()
        reads = []

        class WindowManager:
            @property
            def clipboard(self):
                reads.append(True)
                return "pasted"
        ns = modal_namespace(self.shell, _State(), False, None,
                             _ai={"state": NS(focus=True, extra={})}, ai_panel_open=lambda: True,
                             ai_panel_key=rec("ai"))
        me = NS(_redraw=lambda: None, _clear_transient=lambda: None)
        ctx = NS(window_manager=WindowManager(), window=None)
        for e in (event("MOUSEMOVE", value="NOTHING"), event("A", unicode="a", ascii="a"),
                  event("LEFT_ARROW")):
            e.mouse_x = e.mouse_y = -1
            e.is_repeat = False
            ns["modal"](me, ctx, e)
        self.assertEqual(reads, [], "no clipboard read without a planned paste")
        paste = event("V", ctrl=True)
        paste.mouse_x = paste.mouse_y = -1
        paste.is_repeat = False
        ns["modal"](me, ctx, paste)
        self.assertEqual(reads, [True])
        self.assertEqual(log[-1][1:3], ("paste", "pasted"))

    def test_layer_search_paste_takes_the_first_line(self):
        log, rec = self.calls()
        self.run_modal(_State(), event("V", ctrl=True), clipboard="one\ntwo",
                       layer_search_focused=lambda: True, layer_search_key=rec("search"))
        self.assertEqual(log, [("search", "paste", "one", ("shift", False))])

    def test_ai_enter_policy_and_bug_ctrl_enter(self):
        log, rec = self.calls()
        live = dict(_ai={"state": NS(focus=True, extra={})}, ai_panel_open=lambda: True,
                    ai_panel_key=rec("ai"))
        out, _ = self.run_modal(_State(), event("RET"), event("RET", is_repeat=True),
                                event("RET", shift=True), event("RET", alt=True),
                                event("E", unicode="é", ascii=""), **live)
        self.assertEqual(out, ["RUNNING_MODAL"] * 5)
        self.assertEqual([c[1:3] for c in log], [("submit", ""), ("enter", ""), ("char", "é")])
        log.clear()
        live = dict(_bug={"state": NS(focus=True, extra={})}, bug_panel_open=lambda: True,
                    bug_panel_key=rec("bug"))
        self.run_modal(_State(), event("RET", ctrl=True), event("RET", is_repeat=True),
                       event("E", unicode="é", ascii="e"), **live)
        self.assertEqual([c[1:3] for c in log], [("submit", ""), ("enter", ""), ("char", "e")])

    def test_print_dialog_owns_keys_and_passes_moves(self):
        log, rec = self.calls()
        live = dict(_print_dialog={"state": NS(extra={})}, print_dialog_move=rec("move"),
                    print_dialog_release=rec("release"), print_dialog_key=rec("key"),
                    close_print_dialog=rec("close"))
        out, _ = self.run_modal(_State(), event("MOUSEMOVE", value="NOTHING"),
                                event("LEFTMOUSE", value="RELEASE"), event("ESC", ascii="\x1b"),
                                **live)
        self.assertEqual(out, ["PASS_THROUGH", "PASS_THROUGH", "RUNNING_MODAL"])
        self.assertEqual([c[0] for c in log], ["move", "release", "key", "close"])
        self.assertEqual(log[2][1:3], ("esc", "\x1b"), "print keys carry event.ascii")

    def test_flyout_closes_on_esc_and_clicks_through_outside(self):
        log, rec = self.calls()
        live = dict(_sidebar_flyout_state={"layout": {"panel": None}},
                    sidebar_flyout_close=rec("close"), _point_in_view3d=rec("view3d"))
        out, _ = self.run_modal(_State(), event("ESC"), **live)
        self.assertEqual((out, [c[0] for c in log]), (["RUNNING_MODAL"], ["close"]))
        log.clear()
        out, _ = self.run_modal(_State(), event("LEFTMOUSE"), **live)
        self.assertEqual(out, ["PASS_THROUGH"])
        self.assertEqual([c[0] for c in log], ["close", "view3d"], "click continues")

    def test_drags_capture_pointer_but_not_typing(self):
        log, rec = self.calls()
        live = dict(_gumball_drag={}, _gumball_toggle_copy=rec("copy"),
                    _gumball_update=rec("update"), _gumball_end=rec("end"))
        st = _State()
        out, _ = self.run_modal(st, event("LEFT_ALT"), event("MOUSEMOVE", value="NOTHING"),
                                event("A", unicode="a", ascii="a"),
                                event("LEFTMOUSE", value="RELEASE"), **live)
        self.assertEqual(out, ["RUNNING_MODAL"] * 4)
        self.assertEqual([c[0] for c in log], ["copy", "update", "end"])
        self.assertEqual(st.input_buffer, "a", "typing still reaches the command line")
        log.clear()
        live = dict(_gumball_relocate={}, _gumball_relocate_cancel=rec("cancel"),
                    _pending_menu=object(), _flush_pending_menu=rec("menu"))
        out, _ = self.run_modal(_State(), event("LEFTMOUSE", value="RELEASE"),
                                event("RIGHTMOUSE"), **live)
        self.assertEqual(out, ["RUNNING_MODAL"] * 2)
        self.assertEqual([c[0] for c in log], ["cancel"], "release swallowed, menu not opened")
        log.clear()
        out, _ = self.run_modal(_State(), event("LEFTMOUSE", value="RELEASE"),
                                _pending_menu=object(), _flush_pending_menu=rec("menu"))
        self.assertEqual([c[0] for c in log], ["menu"])

    def test_dock_claims_right_release(self):
        log, rec = self.calls()
        out, _ = self.run_modal(_State(), event("RIGHTMOUSE", value="RELEASE"),
                                claim_right_dock_click=rec("dock", True))
        self.assertEqual((out, [c[0] for c in log]), (["RUNNING_MODAL"], ["dock"]))

    def test_known_finding_esc_does_not_revert_a_control_point_drag(self):
        """KNOWN FINDING (#211): the console head's Esc returns before the drag's own
        Esc branch (ui.py). A deliberate fix must flip this test and its Rust twin."""
        log, rec = self.calls()
        st = _State()
        st.ctx = NS(undo_last=rec("undo"))
        out, _ = self.run_modal(st, event("ESC"), _cp_drag={}, _cp_drag_end=rec("cp_end"),
                                _escape_command=rec("escape"))
        self.assertEqual(out, ["RUNNING_MODAL"])
        self.assertEqual([c[0] for c in log], ["escape"], "drag neither ended nor undone")

    def test_space_helper_used_by_ui_report(self):
        ns = modal_namespace(self.shell, _State())
        for text, active, last, want in (("", None, "Line", True), ("Li", None, "Line", False),
                                         ("", object(), "Line", False), ("", None, "", False)):
            st = _State(text, active, last)
            self.assertIs(ns["_repeat_last_from_space"](st, "SPACE", "PRESS"), want)
            self.assertIs(ns["_repeat_last_from_space"](st, "SPACE", "RELEASE"), False)

    def test_pointer_plan_overlaps_through_real_modal(self):
        log, rec = self.calls()
        area, sp, region = NS(x=0, y=0, width=500, height=500), NS(), NS(x=0, y=0, width=500, height=500)
        base = dict(_view3d_under_mouse=lambda x, y: (area, sp, region),
                    set_active_pane=rec("activate_pane", False))
        # Autocomplete item wins over tab strip.
        st = _State()
        out, _ = self.run_modal(
            st, event("LEFTMOUSE"),
            _point_in_view3d=lambda x, y: True,
            completion_overlay_at=lambda x, y: "Line",
            viewport_tab_at=lambda x, y: "Top",
            viewport_tab_click=rec("tab_click", "tab"),
            **base,
        )
        self.assertEqual(out, ["RUNNING_MODAL"])
        self.assertEqual(st.calls, [("feed_line", "Line")])
        self.assertNotIn("tab_click", [c[0] for c in log])

        # Pane title wins over Gumball handle and selection.
        log.clear()
        out, _ = self.run_modal(
            _State(), event("LEFTMOUSE"),
            _point_in_view3d=lambda x, y: True,
            pane_title_at=lambda x, y: (area, sp, region),
            title_click=rec("title_click", "activate"),
            pane_label=lambda a: "Top",
            _gumball_begin=rec("gumball_begin", True),
            _sel_drag_begin=rec("sel_drag"),
            **base,
        )
        self.assertEqual(out, ["RUNNING_MODAL"])
        self.assertIn("title_click", [c[0] for c in log])
        self.assertNotIn("gumball_begin", [c[0] for c in log])
        self.assertNotIn("sel_drag", [c[0] for c in log])

        # Osnap panel click outside any viewport is claimed.
        log.clear()
        out, _ = self.run_modal(
            _State(), event("LEFTMOUSE"),
            _point_in_view3d=lambda x, y: False,
            osnap_panel_at=lambda x, y: 0,
            osnap_panel_click=rec("osnap", "osnap"),
        )
        self.assertEqual((out, [c[0] for c in log]), (["RUNNING_MODAL"], ["osnap"]))

        # Status-bar click outside any viewport passes through.
        log.clear()
        out, _ = self.run_modal(_State(), event("LEFTMOUSE"), _point_in_view3d=lambda x, y: False)
        self.assertEqual(out, ["PASS_THROUGH"])

        # Tab-strip wheel cycles tabs; wheel outside passes through.
        log.clear()
        out, _ = self.run_modal(
            _State(), event("WHEELDOWNMOUSE"),
            viewport_tab_at=lambda x, y: "Top",
            viewport_tab_wheel=rec("tab_wheel", "switched"),
        )
        self.assertEqual((out, log), (["RUNNING_MODAL"], [("tab_wheel", 1)]))
        log.clear()
        out, _ = self.run_modal(
            _State(), event("WHEELUPMOUSE"),
            viewport_tab_at=lambda x, y: None,
            _note_view_wheel=rec("note_wheel"),
        )
        self.assertEqual((out, log), (["PASS_THROUGH"], [("note_wheel", False)]))

    def test_route_overhead(self):
        bits, ev = self.shell.FOCUSED | self.shell.TAIL, event("A", unicode="a")
        import time
        start = time.perf_counter()
        for _ in range(20000):
            self.shell.route(ev, bits)
        per = (time.perf_counter() - start) / 20000 * 1e6
        print(f"ROUTE_HOST_OVERHEAD python+ctypes_us={per:.2f}", file=sys.stderr)
        self.assertLess(per, 200.0)
        phits = self.shell.pointer_bits(in_view3d=True, has_region=True, has_space=True, pane_title=True)
        pev = event("LEFTMOUSE")
        start = time.perf_counter()
        for _ in range(20000):
            self.shell.pointer_plan(self.shell.PHASE_MODAL_POINTER, pev, phits)
        pper = (time.perf_counter() - start) / 20000 * 1e6
        print(f"POINTER_HOST_OVERHEAD python+ctypes_us={pper:.2f}", file=sys.stderr)
        self.assertLess(pper, 200.0)


def mutations():
    # Routing producers (Enter/Esc reservation, release, Ctrl gate, ASCII fallback)
    # are Rust now; their mutants run against routing.rs (ROUTING.md).
    cases = [
        ("reset unchanged sync", "if text != _last_text:", "if True:"),
        ("forget returned-text acknowledgement", "_last_text = field.text", "pass"),
        ("ignore external replacement", "_field.set_text(text)", "pass"),
        ("drop shift selection", "action, select = decision.action, decision.select",
         "action, select = decision.action, False"),
        ("reverse left", "field.move(-1, select=select)", "field.move(1, select=select)"),
        ("delete acts as backspace", "field.delete()", "field.backspace()"),
        ("cut only copies", "field.cut() if action == CUT else selected", "selected"),
        ("paste types shortcut", "field.insert(clipboard)", 'field.insert("v")'),
        ("ignore native text source", '"unicode" if out.flags & 2 else "ascii" if out.flags & 4',
         '"ascii" if out.flags & 6 else "ascii" if False'),
        ("lose field focus", "edit(route(event, FOCUSED | TAIL)", "edit(route(event, TAIL)"),
        ("drop Ctrl snapshot", '1 * bool(getattr(event, "ctrl", False))', "0"),
        ("drop Shift snapshot", '2 * bool(getattr(event, "shift", False))', "0"),
        ("search pastes every line", 'ch = (ch.splitlines() or [""])[0]', "pass"),
        ("field types the wrong payload", "ch = event.unicode if code == 17 else event.ascii",
         "ch = event.ascii"),
        ("print keys lose ascii", '(getattr(event, "ascii", "") or "") if field == "print" else ""',
         '""'),
        ("owner bits shifted", "sum(1 << i for i, name", "sum(2 << i for i, name"),
        ("capture step misdecoded", "STEPS[detail & 255]", "STEPS[(detail & 255) ^ 1]"),
        ("pointer bits shifted", "_POINTER_HIT_INDEX = {name: 1 << i", "_POINTER_HIT_INDEX = {name: 2 << i"),
    ]
    for label, old, new in cases:
        assert SOURCE_TEXT.count(old) == 1, (label, "mutation target changed")
        with patch.dict(globals(), SOURCE_TEXT=SOURCE_TEXT.replace(old, new)):
            output = io.StringIO()
            suite = unittest.TestSuite(unittest.defaultTestLoader.loadTestsFromTestCase(case)
                                       for case in (ShellInputTests, ModalTrace))
            result = unittest.TextTestRunner(stream=output).run(suite)
        if result.wasSuccessful() or result.errors:
            raise AssertionError(label + ": mutation escaped or crashed\n" + output.getvalue())
        print("RED:", label, "--", len(result.failures), "assertion failure(s)")
    print("All", len(cases), "mutations detected; on-disk source unchanged.")


if __name__ == "__main__":
    if "--mutations" in sys.argv:
        mutations()
    else:
        unittest.main()
