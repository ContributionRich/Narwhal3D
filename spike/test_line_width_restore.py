"""Bug #161: restoring a saved GPU line width must not multiply it by the pixel size.

Blender's `gpu.state.line_width_get()` is PHYSICAL (width x pixel size) and
`line_width_set(w)` stores `max(1, w x pixel size)` (gpu_state.cc, MEASURED). ui.py's
`_restore_line_width` runs here, taken from the source by AST, against that model:
pixel size 2 must stay exactly 2x pixel size 1 across repeated save/restore."""
from __future__ import annotations

import ast
from pathlib import Path
from types import SimpleNamespace
import unittest

UI = Path(__file__).resolve().parents[1] / "narwhal3d" / "ui.py"
NAMES = ("_logical_line_width", "_restore_line_width")


class _BlenderGpu:
    """Blender's two line-width calls at a given pixel size."""

    def __init__(self, pixel_size):
        self.width = max(1.0, 1.0 * pixel_size)  # the host's line_width_set(1.0)
        self.state = SimpleNamespace(line_width_get=lambda: self.width,
                                     line_width_set=self._set)
        self.pixel_size = pixel_size

    def _set(self, w):
        self.width = max(1.0, float(w) * self.pixel_size)


def _load(pixel_size, recorder=None):
    src = UI.read_text(encoding="utf-8")
    tree = ast.parse(src)
    fns = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in NAMES]
    assert len(fns) == len(NAMES), "helpers missing from ui.py"
    bpy = SimpleNamespace(context=SimpleNamespace(preferences=SimpleNamespace(
        system=SimpleNamespace(pixel_size=pixel_size))))
    ns = {"bpy": bpy, "_RECORDER": recorder}
    exec(compile(ast.Module(body=fns, type_ignores=[]), str(UI), "exec"), ns)
    return ns


def _widths(pixel_size, rounds=4):
    ns = _load(pixel_size)
    gpu = _BlenderGpu(pixel_size)
    out = []
    for _ in range(rounds):
        saved = gpu.state.line_width_get()
        gpu.state.line_width_set(2.0)       # a caller's own width
        ns["_restore_line_width"](gpu, saved)
        out.append(gpu.width)
    return out


class LineWidthRestoreTest(unittest.TestCase):
    def test_scale_two_is_twice_scale_one(self):
        self.assertEqual(_widths(1.0), [1.0] * 4)
        self.assertEqual(_widths(2.0), [2.0] * 4)

    def test_recording_widths_stay_logical(self):
        rec = SimpleNamespace(gpu=_BlenderGpu(1.0))
        ns = _load(2.0, recorder=rec)
        ns["_restore_line_width"](rec.gpu, 3.0)
        self.assertEqual(rec.gpu.width, 3.0)

    def test_no_raw_restore_of_a_saved_width(self):
        """Every `line_width_get()` in ui.py is put back through the helper."""
        tree = ast.parse(UI.read_text(encoding="utf-8"))
        saved = set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Assign) and "line_width_get" in ast.unparse(node.value):
                for t in node.targets:
                    for n in ast.walk(t):
                        if isinstance(n, ast.Name):
                            saved.add(n.id)
        self.assertTrue(saved)
        for node in ast.walk(tree):
            if (isinstance(node, ast.Call) and ast.unparse(node.func).endswith("line_width_set")
                    and node.args and isinstance(node.args[0], ast.Name)
                    and node.args[0].id in saved - {"saved"}):
                self.fail(f"raw restore at line {node.lineno}: {ast.unparse(node)}")


if __name__ == "__main__":
    unittest.main()
