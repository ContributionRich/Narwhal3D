"""Native-only command-macro tokenizer.

Rust owns quote/comment splitting, token classification and prefix policy.
Python only loads the checked ABI and converts its caller-owned output into
host dictionaries/tuples. Missing/stale/refused native execution is explicit;
there is no Python tokenizer or size-based Python bypass.
"""
import importlib.util
import json
from pathlib import Path
import sys

__all__ = ["tokenize", "MacroError", "SPECIAL_COMMANDS"]
SPECIAL_COMMANDS = frozenset({"pause", "multipause", "enter", "enterend",
    "noecho", "echo", "setredrawoff", "setredrawon", "run"})


class MacroError(ValueError):
    """A non-string command macro."""


def _native_macro():
    if __package__:
        from . import native_pure
        return native_pure
    name = "narwhal3d_native_pure"
    if name not in sys.modules:
        spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name("native_pure.py"))
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        try:
            spec.loader.exec_module(module)
        except BaseException:
            sys.modules.pop(name, None)
            raise
    return sys.modules[name]


native_pure = _native_macro()


def _steps_from_json(payload):
    """Restore tuple fields after the checked native JSON boundary."""
    steps = json.loads(payload)
    for step in steps:
        if "prefixes" in step:
            step["prefixes"] = tuple(step["prefixes"])
    return steps


def tokenize(macro, *, lossless=False):
    """Tokenize every supported macro through Rust, with no Python replay."""
    if not isinstance(macro, str):
        raise MacroError("a macro is a string; got %s" % type(macro).__name__)
    try:
        payload = native_pure._native_macro(macro, lossless)
    except (UnicodeError, AttributeError) as error:
        raise RuntimeError("native macro tokenizer unavailable or input is not valid UTF-8") from error
    if payload is None:
        raise RuntimeError("native macro tokenizer unavailable, stale, refused input (1 MiB limit), or invalid report; no Python fallback")
    return _steps_from_json(payload)
