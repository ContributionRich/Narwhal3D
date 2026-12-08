"""Pure + native DLL tests for Ghosted and X-Ray display modes (#65).

Runs under plain python (no Blender/bpy required) with NARWHAL_PURE_CORE
pointing at the compiled narwhal_pure_core shared library.
"""
from __future__ import annotations

import importlib.util
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def _load_module(mod_name: str, rel_path: str):
    path = os.path.join(ROOT, rel_path)
    spec = importlib.util.spec_from_file_location(mod_name, path)
    assert spec is not None and spec.loader is not None, path
    mod = importlib.util.module_from_spec(spec)
    sys.modules[mod_name] = mod
    spec.loader.exec_module(mod)
    return mod


ndm = _load_module("narwhal_native_display_modes", os.path.join("narwhal3d", "native_display_modes.py"))
views = _load_module("narwhal_views_65", os.path.join("narwhal3d", "views.py"))
display_modes = _load_module("narwhal_display_modes_65", os.path.join("narwhal3d", "display_modes.py"))

results = []


def check(name):
    def deco(fn):
        try:
            fn()
            results.append((name, "PASS", ""))
        except Exception as exc:  # noqa: BLE001
            results.append((name, "FAIL", repr(exc)))
    return deco


@check("Rust catalog matches views.DISPLAY_MODES and display_modes.MODES")
def _():
    before = ndm._native_calls
    cat = ndm.catalog()
    assert ndm._native_calls > before, "catalog did not invoke native DLL"
    assert len(cat) == 5, len(cat)
    assert tuple((p.name, p.shortcut, p.implemented, p.shading) for p in cat) == views.DISPLAY_MODES
    assert tuple((m.name, m.shortcut_letter, m.implemented, m.blender_shading)
                 for m in display_modes.MODES) == views.DISPLAY_MODES


@check("Ghosted and X-Ray policies carry expected OURS shading parameters")
def _():
    ghosted, err = views.display_mode_policy("Ghosted")
    assert err is None and ghosted is not None, (ghosted, err)
    assert ghosted.name == "Ghosted"
    assert ghosted.shortcut == "G"
    assert ghosted.implemented is True
    assert ghosted.shading == "SOLID_GHOSTED"
    assert ghosted.show_xray is True
    assert ghosted.xray_alpha == 0.5
    assert ghosted.show_wireframes is True
    assert ghosted.wireframe_threshold == 0.0
    assert ghosted.wireframe_opacity == 1.0
    assert ghosted.lit is False

    xray, err = views.display_mode_policy("X-Ray")
    assert err is None and xray is not None, (xray, err)
    assert xray.name == "X-Ray"
    assert xray.shortcut == "X"
    assert xray.implemented is True
    assert xray.shading == "SOLID_XRAY"
    assert xray.show_xray is True
    assert xray.xray_alpha == 0.35
    assert xray.show_wireframes is True
    assert xray.wireframe_threshold == 0.0
    assert xray.wireframe_opacity == 1.0
    assert xray.lit is False


@check("Wireframe, Shaded, and Rendered preserve default shading policies")
def _():
    wf, err = views.display_mode_policy("Wireframe")
    assert err is None and wf is not None
    assert wf.shading == "WIREFRAME"
    assert wf.show_xray is False and wf.xray_alpha == 1.0
    assert wf.show_wireframes is False and wf.wireframe_threshold == 1.0
    assert wf.lit is False

    sh, err = views.display_mode_policy("Shaded")
    assert err is None and sh is not None
    assert sh.shading == "SOLID"
    assert sh.show_xray is False and sh.xray_alpha == 1.0
    assert sh.show_wireframes is True and sh.wireframe_threshold == 0.0
    assert sh.lit is False

    rd, err = views.display_mode_policy("Rendered")
    assert err is None and rd is not None
    assert rd.shading == "SOLID_LIT"
    assert rd.show_xray is False and rd.xray_alpha == 1.0
    assert rd.show_wireframes is False and rd.wireframe_threshold == 0.0
    assert rd.lit is True


@check("Lookup accepts exact names, macro prefixes, hyphenless XRay, and unique prefixes")
def _():
    cases = (
        ("Ghosted", "Ghosted", "SOLID_GHOSTED"),
        ("_Ghosted", "Ghosted", "SOLID_GHOSTED"),
        ("-_ghost", "Ghosted", "SOLID_GHOSTED"),
        ("g", "Ghosted", "SOLID_GHOSTED"),
        ("X-Ray", "X-Ray", "SOLID_XRAY"),
        ("XRay", "X-Ray", "SOLID_XRAY"),
        ("-_XRay", "X-Ray", "SOLID_XRAY"),
        ("_x-ray", "X-Ray", "SOLID_XRAY"),
        ("xr", "X-Ray", "SOLID_XRAY"),
        ("x", "X-Ray", "SOLID_XRAY"),
        ("sh", "Shaded", "SOLID"),
        ("wi", "Wireframe", "WIREFRAME"),
        ("re", "Rendered", "SOLID_LIT"),
    )
    for query, want_name, want_shading in cases:
        mode, err = views.display_mode(query)
        assert err is None and mode == (want_name, True, want_shading), (query, mode, err)

    mode, err = views.display_mode("Monochrome")
    assert mode is None and "unknown display mode" in err and "Monochrome" in err, (mode, err)

    for empty in ("", "   ", "_-", None):
        mode, err = views.display_mode(empty)
        assert mode is None and err == "no display mode given", (empty, mode, err)


@check("display_modes.py shortcut lookup and immutable apply() support Ghosted and X-Ray")
def _():
    assert display_modes.mode_by_shortcut("G").name == "Ghosted"
    assert display_modes.mode_by_shortcut("g").name == "Ghosted"
    assert display_modes.mode_by_shortcut("X").name == "X-Ray"
    assert display_modes.mode_by_shortcut("x").name == "X-Ray"
    assert display_modes.mode_by_shortcut("M") is None

    state = {"Top": "Wireframe", "Perspective": "Shaded"}
    after_active, err = display_modes.apply(state, "Perspective", "Ghosted", "Active")
    assert err is None
    assert state == {"Top": "Wireframe", "Perspective": "Shaded"}, "input dict mutated"
    assert after_active == {"Top": "Wireframe", "Perspective": "Ghosted"}

    after_all, err = display_modes.apply(after_active, "Top", "XRay", "All")
    assert err is None
    assert after_all == {"Top": "X-Ray", "Perspective": "X-Ray"}

    unchanged, err = display_modes.apply(state, "Perspective", "Monochrome", "Active")
    assert unchanged is state and err is not None and "Monochrome" in err


@check("display_mode_for_shading round-trips all five modes and midpoint threshold")
def _():
    assert views.display_mode_for_shading("WIREFRAME") == "Wireframe"
    assert views.display_mode_for_shading("SOLID") == "Shaded"
    assert views.display_mode_for_shading("SOLID", lit=True) == "Rendered"
    assert views.display_mode_for_shading("MATERIAL") == "Rendered"
    assert views.display_mode_for_shading("RENDERED") == "Rendered"
    assert views.display_mode_for_shading("SOLID", show_xray=True, xray_alpha=0.5) == "Ghosted"
    assert views.display_mode_for_shading("SOLID", show_xray=True, xray_alpha=0.35) == "X-Ray"
    assert views.display_mode_for_shading("SOLID", show_xray=True, xray_alpha=0.425) == "X-Ray"
    assert views.display_mode_for_shading("SOLID", show_xray=True, xray_alpha=0.426) == "Ghosted"


@check("Viewport shading application resets X-Ray cleanly across mode transitions")
def _():
    # Mirror ui.set_display_mode's shading/overlay updates against a lightweight
    # mock viewport space and verify readback + state reset on every transition.
    sh = types.SimpleNamespace(
        type="SOLID",
        light="STUDIO",
        studio_light="studio.sl",
        show_shadows=False,
        show_xray=False,
        xray_alpha=1.0,
        show_cavity=False,
        background_type="VIEWPORT",
        color_type="TEXTURE",
        single_color=(1.0, 1.0, 1.0),
        shadow_intensity=0.25,
        background_color=(0.5, 0.5, 0.5),
    )
    ov = types.SimpleNamespace(
        wireframe_threshold=0.0,
        show_wireframes=True,
        wireframe_opacity=1.0,
    )

    def apply_to_mock(mode_name: str):
        policy, err = views.display_mode_policy(mode_name)
        assert err is None and policy is not None, (mode_name, err)
        ov.wireframe_threshold = policy.wireframe_threshold
        if policy.shading == "WIREFRAME":
            sh.type = "WIREFRAME"
            sh.show_xray = policy.show_xray
            ov.show_wireframes = policy.show_wireframes
        else:
            sh.type = "SOLID"
            sh.show_xray = policy.show_xray
            sh.xray_alpha = policy.xray_alpha
            ov.show_wireframes = policy.show_wireframes
            ov.wireframe_opacity = policy.wireframe_opacity
            sh.color_type = "SINGLE" if policy.lit else "TEXTURE"
        return views.display_mode_for_shading(
            sh.type,
            lit=(sh.type == "SOLID" and sh.color_type == "SINGLE"),
            show_xray=sh.show_xray,
            xray_alpha=sh.xray_alpha,
        )

    for sequence_mode in ("Ghosted", "X-Ray", "Shaded", "Rendered", "Wireframe", "Ghosted", "Shaded"):
        readback = apply_to_mock(sequence_mode)
        assert readback == sequence_mode, (sequence_mode, readback)
        if sequence_mode == "Ghosted":
            assert sh.show_xray is True and sh.xray_alpha == 0.5 and ov.show_wireframes is True
        elif sequence_mode == "X-Ray":
            assert sh.show_xray is True and sh.xray_alpha == 0.35 and ov.show_wireframes is True
        elif sequence_mode == "Shaded":
            assert sh.show_xray is False and sh.xray_alpha == 1.0 and ov.show_wireframes is True
        elif sequence_mode == "Rendered":
            assert sh.show_xray is False and sh.color_type == "SINGLE" and ov.show_wireframes is False
        elif sequence_mode == "Wireframe":
            assert sh.type == "WIREFRAME" and sh.show_xray is False and ov.wireframe_threshold == 1.0


@check("SetDisplayModeCmd routes Ghosted and X-Ray without undo and refuses Monochrome")
def _():
    # Isolate sys.modules AND any existing narwhal3d package attributes cleanly.
    sentinel = object()
    saved_modules = {
        k: sys.modules.get(k, sentinel)
        for k in (
            "narwhal3d",
            "narwhal3d.commands",
            "narwhal3d.options",
            "narwhal3d.views",
            "narwhal3d.display_commands",
        )
    }
    existing_pkg = sys.modules.get("narwhal3d")
    saved_pkg_attrs = (
        {
            attr: getattr(existing_pkg, attr, sentinel)
            for attr in ("commands", "options", "views", "display_commands")
        }
        if existing_pkg is not None
        else None
    )
    try:
        fake_pkg = types.ModuleType("narwhal3d")
        fake_pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]

        class _FakeCommand:
            def __init__(self):
                self.args = []
                self.opt = {}

        fake_commands = types.ModuleType("narwhal3d.commands")
        fake_commands.Command = _FakeCommand
        fake_commands.TEXT = "TEXT"
        fake_commands.COMMANDS = {}

        fake_options = types.ModuleType("narwhal3d.options")
        fake_options.ENUM = "ENUM"
        fake_options.Option = lambda *a, **kw: (a, kw)

        sys.modules["narwhal3d"] = fake_pkg
        sys.modules["narwhal3d.commands"] = fake_commands
        sys.modules["narwhal3d.options"] = fake_options
        sys.modules["narwhal3d.views"] = views
        fake_pkg.commands = fake_commands
        fake_pkg.options = fake_options
        fake_pkg.views = views

        dc = _load_module(
            "narwhal3d.display_commands",
            os.path.join("narwhal3d", "display_commands.py"),
        )
        cmd = fake_commands.COMMANDS["setdisplaymode"]
        assert cmd.records_undo is False, "display mode changes must not record undo"
        prompt = cmd.steps[0][0]
        assert "Ghosted" in prompt and "X-Ray" in prompt, prompt

        calls = []
        dc.mode_setter = lambda name, scope: (calls.append((name, scope)) or f"set:{name}:{scope}")

        cmd.args = ["Ghosted"]
        cmd.opt = {"Viewport": "Active"}
        msg, done = cmd.execute(None)
        assert done is True and msg == "set:Ghosted:Active", (msg, done)

        cmd.args = ["XRay"]
        cmd.opt = {"Viewport": "All"}
        msg, done = cmd.execute(None)
        assert done is True and msg == "set:X-Ray:All", (msg, done)
        assert calls == [("Ghosted", "Active"), ("X-Ray", "All")], calls

        cmd.args = ["Monochrome"]
        cmd.opt = {"Viewport": "Active"}
        msg, done = cmd.execute(None)
        assert done is True and "unknown display mode" in msg and "Monochrome" in msg, (msg, done)
        assert len(calls) == 2, "unbuilt mode must not invoke mode_setter"

        dc.mode_setter = None
        cmd.args = ["Ghosted"]
        msg, done = cmd.execute(None)
        assert done is True and "headless" in msg, (msg, done)
    finally:
        for k, v in saved_modules.items():
            if v is sentinel:
                sys.modules.pop(k, None)
            else:
                sys.modules[k] = v
        if existing_pkg is not None and saved_pkg_attrs is not None:
            for attr, val in saved_pkg_attrs.items():
                if val is sentinel:
                    if hasattr(existing_pkg, attr):
                        delattr(existing_pkg, attr)
                else:
                    setattr(existing_pkg, attr, val)


@check("Native adapter refuses empty or missing NARWHAL_PURE_CORE without Python fallback")
def _():
    saved_env = os.environ.get("NARWHAL_PURE_CORE")
    saved_cache = ndm._cache
    try:
        ndm._cache = None
        os.environ["NARWHAL_PURE_CORE"] = ""
        try:
            ndm.lookup("Ghosted")
        except ndm.NativeDisplayModesError:
            pass
        else:
            raise AssertionError("empty NARWHAL_PURE_CORE must fail loudly")

        ndm._cache = None
        os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "nonexistent_pure_core.dll")
        try:
            ndm.lookup("X-Ray")
        except ndm.NativeDisplayModesError:
            pass
        else:
            raise AssertionError("missing NARWHAL_PURE_CORE must fail loudly")
    finally:
        if saved_env is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = saved_env
        ndm._cache = saved_cache


@check("Self-selected Ghosted and X-Ray alpha/overlay values are documented with OURS comments")
def _():
    rs_src = open(
        os.path.join(ROOT, "native", "pure_core", "src", "display_modes.rs"),
        encoding="utf-8",
    ).read()
    assert "OURS (#65)" in rs_src and "GHOSTED_XRAY_ALPHA" in rs_src and "XRAY_ALPHA" in rs_src
    views_src = open(
        os.path.join(ROOT, "narwhal3d", "views.py"),
        encoding="utf-8",
    ).read()
    assert "OURS (#65)" in views_src and "SOLID_GHOSTED" in views_src and "SOLID_XRAY" in views_src


print(f"\n{'=' * 60}")
print(" Ghosted & X-Ray display modes tests (Rust pure_core + Python)")
print(f"{'=' * 60}")
width = max(len(n) for n, _, _ in results)
for name, status, detail in results:
    mark = "OK " if status == "PASS" else "FAIL"
    print(f" [{mark}] {name.ljust(width)}  {detail}")

fails = [r for r in results if r[1] != "PASS"]
print(f"\n {len(results) - len(fails)}/{len(results)} passed")
sys.exit(1 if fails else 0)
