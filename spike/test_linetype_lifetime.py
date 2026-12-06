"""SDK-bound regression: run with the bundled Python, never in an owner process.

Python is necessary to exercise rhino3dm's Python wrapper destruction. Extract the
production Properties/enum functions with the real validating value model.
--launch-blender PATH also checks real model lookup and production row formatting
in isolated background Blender, including an automated source-contract mutation.
"""
import ast
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import types

ROOT = Path(__file__).resolve().parents[1]


def exercise(source, mode, *, blender=False):
    import gc
    import rhino3dm as r3
    tree = ast.parse(source)
    functions = [next(n for n in tree.body if isinstance(n, ast.FunctionDef)
                      and n.name == name)
                 for name in ("_enum_name", "_color_value", "_object_properties")]
    pkg = sys.modules.get("narwhal3d")
    if pkg is None:
        pkg = types.ModuleType("narwhal3d")
        pkg.__path__ = [str(ROOT / "narwhal3d")]
        sys.modules["narwhal3d"] = pkg
    sys.path.insert(0, str(ROOT))
    from narwhal3d.object_properties import ObjectProperties
    doc = r3.File3dm()
    doc.Linetypes.Add(r3.Linetype.Dashed)
    layer = r3.Layer()
    layer.Name = "Disposable"
    layer.LinetypeIndex = 0 if mode == "layer" else -1
    index = doc.Layers.Add(layer)
    attrs = r3.ObjectAttributes()
    attrs.Name = "Point"
    attrs.ColorSource = r3.ObjectColorSource.ColorFromObject
    attrs.LayerIndex = index
    attrs.LinetypeIndex = 0 if mode == "object" else -1
    attrs.LinetypeSource = (r3.ObjectLinetypeSource.LinetypeFromObject if mode == "object"
                            else r3.ObjectLinetypeSource.LinetypeFromLayer)
    oid = doc.Objects.AddPoint(r3.Point3d(0, 0, 0), attrs)
    obj = doc.Objects.FindId(oid)
    env = dict(app_state=types.SimpleNamespace(model=types.SimpleNamespace(file=doc)),
               _properties_object=lambda name: obj,
               ObjectProperties=ObjectProperties)
    if blender:
        # Real Blender import and production object lookup, not the extracted function.
        from narwhal3d import ui
        from narwhal3d.model import NarwhalModel
        model = NarwhalModel()
        model.file = doc
        ui.app_state.model = model
        if "--mutate-source" in sys.argv:
            # Re-break only the production caller's enum translation in memory.
            exec(compile(ast.Module(body=functions, type_ignores=[]),
                         str(ROOT / "narwhal3d/ui.py"), "exec"), ui.__dict__)
        env["_object_properties"] = ui._object_properties
    else:
        exec(compile(ast.Module(body=functions, type_ignores=[]), str(ROOT / "narwhal3d/ui.py"), "exec"), env)
    for _ in range(30):
        result = env["_object_properties"]("Point", details=[])
        assert isinstance(result, ObjectProperties)
        assert result.linetype == "Name unavailable (SDK lifetime issue; index 0)"
        assert result.linetype_source == ("specified" if mode == "object" else "layer")
        assert result.display_color_source == "custom"
        if blender:
            rows = dict(ui.rightpanel.property_rows([result]))
            assert rows["Linetype"] == result.linetype
            assert rows["Linetype source"] == result.linetype_source
            assert rows["Display Color source"] == "custom"
    assert len(doc.Linetypes) == 1
    assert obj.Attributes.LinetypeIndex == attrs.LinetypeIndex
    assert doc.Layers[index].LinetypeIndex == layer.LinetypeIndex
    if blender:
        ui.app_state.model = None
    env.clear()
    del obj, doc
    gc.collect()


if __name__ == "__main__":
    if sys.platform != "win32":
        import resource
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    if "--launch-blender" in sys.argv:
        executable = sys.argv[sys.argv.index("--launch-blender") + 1]
        for label, extra, expected in (("fixed", [], 0),
                                       ("source mutant", ["--mutate-source"], 1),
                                       ("restored", [], 0)):
            with tempfile.TemporaryDirectory(prefix="linetype-host-", dir="/var/tmp") as tmp:
                env = os.environ.copy()
                env.update({key: tmp for key in ("BLENDER_USER_CONFIG",
                           "BLENDER_USER_SCRIPTS", "BLENDER_USER_DATAFILES")})
                env.update(PYTHONDONTWRITEBYTECODE="1", OMP_NUM_THREADS="2")
                cmd = [executable, "-b", "-t", "2", "--factory-startup",
                       "--python-exit-code", "1", "--python", str(Path(__file__).resolve()),
                       "--", "--blender", *extra]
                child = subprocess.run(cmd, cwd=ROOT, env=env, text=True,
                                       capture_output=True, timeout=120)
                print(f"ARGV {cmd!r}\n{child.stdout}{child.stderr}", flush=True)
                assert child.returncode == expected, (label, child.returncode)
                if extra:
                    assert "invalid linetype_source: 'custom'" in child.stdout + child.stderr
                print(f"Blender {label}: expected exit {expected} verified", flush=True)
    elif "--blender" in sys.argv:
        source = (ROOT / "narwhal3d/ui.py").read_text()
        if "--mutate-source" in sys.argv:
            anchor = '    if lt_source == "custom":\n        lt_source = "specified"\n'
            assert source.count(anchor) == 1
            source = source.replace(anchor, "")
        for mode in ("object", "layer"):
            exercise(source, mode, blender=True)
            print(f"Blender Properties {mode}: PASS", flush=True)
    elif len(sys.argv) > 1 and sys.argv[1] == "--child":
        exercise(sys.stdin.read(), sys.argv[2])
    else:
        source = (ROOT / "narwhal3d/ui.py").read_text()
        mutate = "--mutate" in sys.argv
        if mutate:
            for index in ("lt_index", "layer_lt"):
                assert source.count(f'f"Name unavailable (SDK lifetime issue; index {{int({index})}})"') == 1
            source = source.replace(
                'f"Name unavailable (SDK lifetime issue; index {int(lt_index)})"',
                'getattr(app_state.model.file.Linetypes[int(lt_index)], "Name", None)').replace(
                'f"Name unavailable (SDK lifetime issue; index {int(layer_lt)})"',
                'getattr(app_state.model.file.Linetypes[int(layer_lt)], "Name", None)')
        for mode in ("object", "layer"):
            child = subprocess.run([sys.executable, __file__, "--child", mode],
                                   input=source, text=True, capture_output=True, timeout=20,
                                   cwd="/var/tmp")
            assert child.returncode == (-signal.SIGSEGV if mutate else 0), (mode, child.returncode, child.stderr)
            print(f"{mode}: {'mutant rejected' if mutate else 'PASS'} (exit {child.returncode})")
