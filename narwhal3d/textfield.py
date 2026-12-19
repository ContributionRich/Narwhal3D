"""Shared text editor with mandatory persistent Rust ownership (no bpy).

`TextField` delegates editing, caret movement, selection, and Unicode limits
to the native `ui_core` editor ABI (`narwhal3d/native_textfield.py`).
Text layout, wrapping, hit-testing, and fitting live in `narwhal3d/native_text_layout.py`
(`NativeTextLayoutSession`).
"""


if __package__:
    from .native_textfield import TextField
else:
    # File-path consumers (including the existing pure test harness) have no package.
    import importlib.util as _importlib_util
    import pathlib as _pathlib
    import sys as _sys
    _name = "_narwhal_native_textfield"
    if _name not in _sys.modules:
        _spec = _importlib_util.spec_from_file_location(
            _name, _pathlib.Path(__file__).with_name("native_textfield.py"))
        _module = _importlib_util.module_from_spec(_spec)
        _sys.modules[_name] = _module
        _spec.loader.exec_module(_module)
    TextField = _sys.modules[_name].TextField
