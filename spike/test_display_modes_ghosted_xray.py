"""Pure + native DLL tests for display modes: Ghosted, X-Ray refusal (#65) and
diagnostic Diffuse/Chrome/Zebra/Curvature/Min Radius shading (#1119).

Runs under plain python (no Blender/bpy required) with NARWHAL_PURE_CORE
pointing at the compiled narwhal_pure_core shared library.

Drives the REAL production functions from narwhal3d/ui.py (`set_display_mode`,
`display_mode_of`, `display_mode_of_space`, `rendered_picture_objects`) via
direct AST extraction rather than copying their logic into a mock, so breaking
production code (e.g. deleting `sh.show_xray = policy.show_xray`) turns this
suite RED immediately.
"""
from __future__ import annotations

import ast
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


def _load_real_ui_display_fns(fake_bpy_objects):
    """Compile the actual production display-mode functions from narwhal3d/ui.py."""
    ui_path = os.path.join(ROOT, "narwhal3d", "ui.py")
    src = open(ui_path, encoding="utf-8").read()
    tree = ast.parse(src, filename=ui_path)
    want = {
        "set_display_mode",
        "display_mode_of",
        "display_mode_of_space",
        "rendered_picture_objects",
        "_space_key",
    }
    selected = [
        node for node in tree.body
        if isinstance(node, ast.FunctionDef) and node.name in want
    ]
    assert {n.name for n in selected} == want, (
        f"missing expected functions in ui.py: {want - {n.name for n in selected}}"
    )
    mod_ast = ast.Module(body=selected, type_ignores=[])
    ast.fix_missing_locations(mod_ast)
    ns = {
        "views": views,
        "VIEWPORT_BG": (0.2, 0.2, 0.2, 1.0),
        "pane_label": lambda _area: "Perspective",
        "_diagnostic_display_modes": {},
        "bpy": types.SimpleNamespace(data=types.SimpleNamespace(objects=fake_bpy_objects)),
    }
    exec(compile(mod_ast, ui_path, "exec"), ns)
    return ns


def _fake_view3d_area():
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
        show_floor=True,
        show_ortho_grid=True,
        show_axis_x=True,
        show_axis_y=True,
        show_wireframes=True,
        wireframe_opacity=1.0,
    )
    space = types.SimpleNamespace(type="VIEW_3D", shading=sh, overlay=ov)
    area = types.SimpleNamespace(spaces=[space], redraws=0)
    area.tag_redraw = lambda: setattr(area, "redraws", area.redraws + 1)
    return area, space


results = []


def check(name):
    def deco(fn):
        try:
            fn()
            results.append((name, "PASS", ""))
        except Exception as exc:  # noqa: BLE001
            results.append((name, "FAIL", repr(exc)))
    return deco


@check("Retired Python twin narwhal3d/display_modes.py is deleted")
def _():
    twin_path = os.path.join(ROOT, "narwhal3d", "display_modes.py")
    assert not os.path.exists(twin_path), f"Python twin still exists: {twin_path}"


@check("Rust catalog matches views.DISPLAY_MODES (derived directly from Rust)")
def _():
    before = ndm._native_calls
    cat = ndm.catalog()
    assert ndm._native_calls > before, "catalog did not invoke native DLL"
    assert len(cat) == 10, len(cat)
    assert tuple((p.name, p.shortcut, p.implemented, p.shading) for p in cat) == views.DISPLAY_MODES
    assert views.DISPLAY_MODES == (
        ("Wireframe", "W", True, "WIREFRAME"),
        ("Shaded", "S", True, "SOLID"),
        ("Rendered", "R", True, "SOLID_LIT"),
        ("Ghosted", "G", True, "SOLID_GHOSTED"),
        ("X-Ray", "X", False, None),
        ("Diffuse", "D", True, "DIAGNOSTIC_DIFFUSE"),
        ("Chrome", "C", True, "DIAGNOSTIC_CHROME"),
        ("Zebra", "Z", True, "DIAGNOSTIC_ZEBRA"),
        ("Curvature", "K", True, "DIAGNOSTIC_CURVATURE"),
        ("Min Radius", "M", True, "DIAGNOSTIC_MIN_RADIUS"),
    ), views.DISPLAY_MODES


@check("Ghosted policy carries expected OURS shading parameters and X-Ray is unimplemented")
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
    assert xray.implemented is False
    assert xray.shading is None


@check("Diagnostic styles come from Rust with finite parameters and ramp colors")
def _():
    by_name = {p.name: p for p in ndm.catalog()}
    for name, want_style in (("Diffuse", 0), ("Chrome", 1), ("Zebra", 2),
                             ("Curvature", 3), ("Min Radius", 4)):
        before = ndm._native_calls
        style = ndm.diagnostic_style(by_name[name].mode_id)
        assert ndm._native_calls > before, f"{name} style did not invoke native DLL"
        assert style is not None and style.style == want_style, (name, style)
        assert 0.0 <= style.ambient <= 1.0
        for ramp in (style.ramp_low, style.ramp_mid, style.ramp_high):
            assert len(ramp) == 4 and all(0.0 <= v <= 1.0 for v in ramp), (name, ramp)
    assert ndm.diagnostic_style(by_name["Shaded"].mode_id) is None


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


@check("Lookup resolves Ghosted, refuses X-Ray and Monochrome as unbuilt, and rejects unknowns")
def _():
    implemented_cases = (
        ("Ghosted", "Ghosted", "SOLID_GHOSTED"),
        ("_Ghosted", "Ghosted", "SOLID_GHOSTED"),
        ("-_ghost", "Ghosted", "SOLID_GHOSTED"),
        ("g", "Ghosted", "SOLID_GHOSTED"),
        ("sh", "Shaded", "SOLID"),
        ("wi", "Wireframe", "WIREFRAME"),
        ("r", "Rendered", "SOLID_LIT"),
        ("re", "Rendered", "SOLID_LIT"),
        ("Diffuse", "Diffuse", "DIAGNOSTIC_DIFFUSE"),
        ("_diff", "Diffuse", "DIAGNOSTIC_DIFFUSE"),
        ("d", "Diffuse", "DIAGNOSTIC_DIFFUSE"),
        ("Chrome", "Chrome", "DIAGNOSTIC_CHROME"),
        ("ch", "Chrome", "DIAGNOSTIC_CHROME"),
        ("Zebra", "Zebra", "DIAGNOSTIC_ZEBRA"),
        ("_zeb", "Zebra", "DIAGNOSTIC_ZEBRA"),
        ("z", "Zebra", "DIAGNOSTIC_ZEBRA"),
        ("Curvature", "Curvature", "DIAGNOSTIC_CURVATURE"),
        ("cu", "Curvature", "DIAGNOSTIC_CURVATURE"),
        ("MinRadius", "Min Radius", "DIAGNOSTIC_MIN_RADIUS"),
        ("_min", "Min Radius", "DIAGNOSTIC_MIN_RADIUS"),
        # A canonical shortcut mode wins over an unbuilt reference name on a prefix.
        ("m", "Min Radius", "DIAGNOSTIC_MIN_RADIUS"),
    )
    for query, want_name, want_shading in implemented_cases:
        mode, err = views.display_mode(query)
        assert err is None and mode == (want_name, True, want_shading), (query, mode, err)

    unbuilt_cases = (
        ("X-Ray", "X-Ray"),
        ("XRay", "X-Ray"),
        ("-_XRay", "X-Ray"),
        ("_x-ray", "X-Ray"),
        ("xr", "X-Ray"),
        ("x", "X-Ray"),
        ("Monochrome", "Monochrome"),
        ("_mono", "Monochrome"),
        ("Technical", "Technical"),
        ("Artistic", "Artistic"),
        ("Pen", "Pen"),
        ("Arctic", "Arctic"),
        ("Raytraced", "Raytraced"),
    )
    for query, want_name in unbuilt_cases:
        mode, err = views.display_mode(query)
        assert err is None and mode == (want_name, False, None), (query, mode, err)

    amb_c, amb_c_err = views.display_mode("c")
    assert amb_c is None and "ambiguous" in amb_c_err and "Chrome" in amb_c_err \
        and "Curvature" in amb_c_err, (amb_c, amb_c_err)

    amb, amb_err = views.display_mode("ar")
    assert amb is None and "ambiguous" in amb_err and "Artistic" in amb_err and "Arctic" in amb_err, (
        amb, amb_err
    )

    bogus, bogus_err = views.display_mode("NotARealMode")
    assert bogus is None and "unknown display mode" in bogus_err and "NotARealMode" in bogus_err, (
        bogus, bogus_err
    )

    for empty in ("", "   ", "_-", None):
        mode, err = views.display_mode(empty)
        assert mode is None and err == "no display mode given", (empty, mode, err)


@check("Native shortcut lookup resolves W/S/R/G/X/D/C and ignores unknown letters")
def _():
    assert ndm.by_shortcut("W").name == "Wireframe"
    assert ndm.by_shortcut("S").name == "Shaded"
    assert ndm.by_shortcut("R").name == "Rendered"
    assert ndm.by_shortcut("G").name == "Ghosted"
    assert ndm.by_shortcut("g").name == "Ghosted"
    assert ndm.by_shortcut("X").name == "X-Ray"
    assert ndm.by_shortcut("X").implemented is False
    assert ndm.by_shortcut("D").name == "Diffuse"
    assert ndm.by_shortcut("d").name == "Diffuse"
    assert ndm.by_shortcut("C").name == "Chrome"
    assert ndm.by_shortcut("Z").name == "Zebra"
    assert ndm.by_shortcut("K").name == "Curvature"
    assert ndm.by_shortcut("M").name == "Min Radius"
    assert ndm.by_shortcut("Q") is None


@check("display_mode_for_shading round-trips Wireframe, Shaded, Rendered, and Ghosted")
def _():
    assert views.display_mode_for_shading("WIREFRAME") == "Wireframe"
    assert views.display_mode_for_shading("SOLID") == "Shaded"
    assert views.display_mode_for_shading("SOLID", lit=True) == "Rendered"
    assert views.display_mode_for_shading("MATERIAL") == "Rendered"
    assert views.display_mode_for_shading("RENDERED") == "Rendered"
    assert views.display_mode_for_shading("SOLID", show_xray=True, xray_alpha=0.5) == "Ghosted"


@check("Real ui.set_display_mode drives every transition, refuses X-Ray/Monochrome, and keeps Pictures in Ghosted")
def _():
    class _FakePicObj:
        def __init__(self, name, *, is_picture=True, obj_type="MESH", visible=True):
            self.name = name
            self.type = obj_type
            self._is_picture = is_picture
            self._visible = visible

        def get(self, key, default=None):
            if key == "narwhal_picture":
                return self._is_picture
            return default

        def visible_get(self):
            return self._visible

    pic_visible = _FakePicObj("PicA", is_picture=True, obj_type="MESH", visible=True)
    pic_hidden = _FakePicObj("PicHidden", is_picture=True, obj_type="MESH", visible=False)
    regular_mesh = _FakePicObj("Box", is_picture=False, obj_type="MESH", visible=True)

    ui_ns = _load_real_ui_display_fns([pic_visible, pic_hidden, regular_mesh])
    set_display_mode = ui_ns["set_display_mode"]
    display_mode_of = ui_ns["display_mode_of"]
    display_mode_of_space = ui_ns["display_mode_of_space"]
    rendered_picture_objects = ui_ns["rendered_picture_objects"]

    area, space = _fake_view3d_area()
    sh = space.shading
    ov = space.overlay

    sequence = (
        "Ghosted",
        "Shaded",
        "Ghosted",
        "Rendered",
        "Ghosted",
        "Wireframe",
        "Ghosted",
        "Diffuse",
        "Chrome",
        "Zebra",
        "Curvature",
        "Min Radius",
        "Shaded",
    )
    for mode_name in sequence:
        before_redraws = area.redraws
        ok, msg = set_display_mode(area, mode_name)
        assert ok is True and mode_name in msg, (mode_name, ok, msg)
        assert area.redraws == before_redraws + 1
        assert display_mode_of(area) == mode_name, (mode_name, display_mode_of(area))
        assert display_mode_of_space(space) == mode_name

        pics = rendered_picture_objects(space)
        if mode_name == "Ghosted":
            assert sh.type == "SOLID" and sh.show_xray is True and sh.xray_alpha == 0.5
            assert sh.color_type == "TEXTURE"
            assert ov.show_wireframes is True and ov.wireframe_threshold == 0.0
            assert pics == [pic_visible], pics
        elif mode_name == "Shaded":
            assert sh.type == "SOLID" and sh.show_xray is False and sh.xray_alpha == 1.0
            assert sh.color_type == "TEXTURE"
            assert ov.show_wireframes is True and ov.wireframe_threshold == 0.0
            assert pics == [pic_visible], pics
        elif mode_name == "Rendered":
            assert sh.type == "SOLID" and sh.show_xray is False and sh.color_type == "SINGLE"
            assert ov.show_wireframes is False
            assert pics == [pic_visible], pics
        elif mode_name == "Wireframe":
            assert sh.type == "WIREFRAME" and sh.show_xray is False
            assert ov.show_wireframes is False and ov.wireframe_threshold == 1.0
            assert pics == [], pics
        elif mode_name in ("Diffuse", "Chrome", "Zebra", "Curvature", "Min Radius"):
            assert sh.type == "SOLID" and sh.light == "FLAT" and sh.show_xray is False
            assert sh.show_cavity is False and sh.show_shadows is False
            assert sh.color_type == "SINGLE"
            assert ov.show_wireframes is False and ov.wireframe_threshold == 0.0
            assert pics == [], pics

    # Refusals must not mutate active viewport shading or redraw count.
    ok, _ = set_display_mode(area, "Ghosted")
    assert ok is True
    redraws_before = area.redraws
    for unbuilt in ("X-Ray", "XRay", "Monochrome", "Technical"):
        ok, msg = set_display_mode(area, unbuilt)
        assert ok is False and "not implemented yet" in msg, (unbuilt, ok, msg)
        assert display_mode_of(area) == "Ghosted"
        assert sh.show_xray is True and sh.xray_alpha == 0.5
        assert area.redraws == redraws_before

    ok, msg = set_display_mode(area, "TotallyUnknownMode")
    assert ok is False and "unknown display mode" in msg, (ok, msg)
    assert display_mode_of(area) == "Ghosted"
    assert area.redraws == redraws_before


@check("SetDisplayModeCmd routes Ghosted without undo and refuses X-Ray and Monochrome as not implemented yet")
def _():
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

        cmd.args = ["_ghost"]
        cmd.opt = {"Viewport": "All"}
        msg, done = cmd.execute(None)
        assert done is True and msg == "set:Ghosted:All", (msg, done)
        assert calls == [("Ghosted", "Active"), ("Ghosted", "All")], calls

        for unbuilt_arg, want_name in (("XRay", "X-Ray"), ("X-Ray", "X-Ray"), ("Monochrome", "Monochrome")):
            cmd.args = [unbuilt_arg]
            cmd.opt = {"Viewport": "Active"}
            msg, done = cmd.execute(None)
            assert done is True and "not implemented yet" in msg and want_name in msg, (
                unbuilt_arg, msg, done
            )
        assert len(calls) == 2, "unbuilt modes must not invoke mode_setter"

        cmd.args = ["BogusMode"]
        cmd.opt = {"Viewport": "Active"}
        msg, done = cmd.execute(None)
        assert done is True and "unknown display mode" in msg and "BogusMode" in msg, (msg, done)
        assert len(calls) == 2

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


@check("Self-selected Ghosted alpha/overlay values are documented with OURS comments")
def _():
    rs_src = open(
        os.path.join(ROOT, "native", "pure_core", "src", "display_modes.rs"),
        encoding="utf-8",
    ).read()
    assert "OURS (#65)" in rs_src and "GHOSTED_XRAY_ALPHA" in rs_src
    views_src = open(
        os.path.join(ROOT, "narwhal3d", "views.py"),
        encoding="utf-8",
    ).read()
    assert "OURS (#65)" in views_src and "native_display_modes.catalog()" in views_src


print(f"\n{'=' * 60}")
print(" Ghosted display mode & refusal tests (Rust pure_core + Python)")
print(f"{'=' * 60}")
width = max(len(n) for n, _, _ in results)
for name, status, detail in results:
    mark = "OK " if status == "PASS" else "FAIL"
    print(f" [{mark}] {name.ljust(width)}  {detail}")

fails = [r for r in results if r[1] != "PASS"]
print(f"\n {len(results) - len(fails)}/{len(results)} passed")
sys.exit(1 if fails else 0)
