"""Tests for the layer colour helpers. Pure Python, no bpy.

* `to_hex` names exactly the 0..255 triple and refuses anything else;
* layer-only initialization sets Value 255 without mutating the input colour;
* no desktop colour tool remains: the module runs no host program.

Run: tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 spike/test_colordialog.py
"""
import importlib.util
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def _load(name, filename):
    spec = importlib.util.spec_from_file_location(
        name, os.path.join(ROOT, "narwhal3d", filename))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cd = _load("narwhal_colordialog", "colordialog.py")

results = []


def check(name):
    def deco(fn):
        try:
            fn()
            results.append((name, "PASS", ""))
        except Exception as e:  # noqa: BLE001
            results.append((name, "FAIL", repr(e)))
    return deco


@check("module loads without bpy, exposes only the popup helpers, runs no program")
def _():
    assert "bpy" not in sys.modules
    assert callable(cd.to_hex) and callable(cd.layer_picker_initial)
    for gone in ("ask_color", "parse_color", "set_backend", "backend", "_Kdialog", "_Zenity"):
        assert not hasattr(cd, gone), gone
    source = open(os.path.join(ROOT, "narwhal3d", "colordialog.py"), encoding="utf-8").read()
    for word in ("subprocess", "kdialog", "zenity", "shutil"):
        assert word not in source, word


@check("to_hex names the exact triple")
def _():
    assert cd.to_hex((255, 0, 0)) == "#ff0000"
    assert cd.to_hex((18, 52, 86)) == "#123456"
    assert cd.to_hex((0, 0, 0)) == "#000000"
    assert cd.to_hex((255, 255, 255)) == "#ffffff"


@check("to_hex refuses out-of-range and wrong shape")
def _():
    for bad in ((256, 0, 0), (0, 0, -1), (1, 2), (1, 2, 3, 4), "nope"):
        try:
            cd.to_hex(bad)
            raise AssertionError(f"to_hex should have refused {bad!r}")
        except ValueError:
            pass


@check("layer picker: black starts white; every nonblack default has Value 255")
def _():
    assert cd.layer_picker_initial((0, 0, 0)) == (255, 255, 255)
    assert cd.layer_picker_initial((128, 64, 32)) == (255, 128, 64)
    assert cd.layer_picker_initial((1, 6, 0)) == (43, 255, 0)  # 42.5 rounds up
    for rgb in ((255, 128, 64), (0, 255, 17), (12, 0, 255), (255, 255, 255)):
        assert cd.layer_picker_initial(rgb) == rgb, rgb
    for grey in (1, 64, 128, 254):
        assert cd.layer_picker_initial((grey, grey, grey)) == (255, 255, 255)


@check("layer picker: channel ratios preserved within one byte for every peak")
def _():
    for peak in range(1, 256):
        for c in range(peak + 1):
            for rgb in ((peak, c, 0), (0, peak, c), (c, 0, peak)):
                initial = cd.layer_picker_initial(rgb)
                assert isinstance(initial, tuple) and len(initial) == 3
                assert max(initial) == 255, (rgb, initial)
                for before, after in zip(rgb, initial):
                    assert type(after) is int and 0 <= after <= 255
                    assert abs(after * peak - before * 255) <= peak, (rgb, initial)


@check("layer picker: validation/coercion follows to_hex, invalid colours refuse")
def _():
    assert cd.layer_picker_initial(["128", "64", "32"]) == (255, 128, 64)
    for bad in (None, (256, 0, 0), (0, -1, 0), (), (1, 2), (1, 2, 3, 4),
                "nope", ("bad", 0, 0)):
        try:
            cd.layer_picker_initial(bad)
        except ValueError:
            pass
        else:
            raise AssertionError(f"layer_picker_initial should have refused {bad!r}")


# ---------------------------------------------------------------------------
failed = 0
for name, status, detail in results:
    print(f"[{status}] {name}" + (f"  -- {detail}" if detail else ""))
    if status == "FAIL":
        failed += 1
print(f"\n{len(results) - failed}/{len(results)} passed")
sys.exit(1 if failed else 0)
