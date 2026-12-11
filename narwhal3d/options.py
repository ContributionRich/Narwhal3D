"""Command options: required Rust resolution, value coercion and prompt formatting.

Rust (`narwhal_pure_core`) owns key assignment, exact/key/prefix/enum resolution,
boolean/enum/numeric-with-unit coercion, option value formatting, prompt assembly,
and activation-key splitting. Python retains only thin Option/Match holders and
fail-closed ctypes marshalling (no Python fallback).
"""
from __future__ import annotations

import array
import ctypes
from functools import lru_cache
import json
import os
from pathlib import Path
import sys

_KIND_IDS = {'mode': 0, 'toggle': 1, 'enum': 2, 'value': 3}


@lru_cache(maxsize=4)
def _resolver(path):
    """Bind only the explicit or adjacent packaged core; no Python replay."""
    suffix = ('narwhal_pure_core.dll' if sys.platform == 'win32' else
              'libnarwhal_pure_core.dylib' if sys.platform == 'darwin' else
              'libnarwhal_pure_core.so')
    library_path = Path(path).expanduser() if path else Path(__file__).parent / 'native' / suffix
    try:
        lib = ctypes.CDLL(str(library_path))
        abi = lib.narwhal_pure_core_options_abi
        abi.argtypes, abi.restype = [], ctypes.c_uint32
        core = lib.narwhal_pure_core_abi_version
        core.argtypes, core.restype = [], ctypes.c_uint32
        if core() != 1 or abi() != 1:
            raise RuntimeError('Required Rust option resolver ABI is stale; not replayed')
        u32p = ctypes.POINTER(ctypes.c_uint32)
        szp = ctypes.POINTER(ctypes.c_size_t)
        i32p = ctypes.POINTER(ctypes.c_int32)
        resolve = lib.narwhal_pure_core_options_resolve
        resolve.argtypes = [u32p, ctypes.c_size_t, ctypes.c_uint32, u32p, ctypes.c_size_t, szp]
        resolve.restype = ctypes.c_int32
        prompt = lib.narwhal_pure_core_options_prompt
        prompt.argtypes, prompt.restype = resolve.argtypes, ctypes.c_int32
        pbool = lib.narwhal_pure_core_options_parse_bool
        pbool.argtypes, pbool.restype = [ctypes.c_char_p, ctypes.c_size_t, i32p], ctypes.c_int32
        fbool = lib.narwhal_pure_core_options_format_bool
        fbool.argtypes = [ctypes.c_int32, ctypes.c_void_p, ctypes.c_size_t, szp]
        fbool.restype = ctypes.c_int32
        ksplit = lib.narwhal_pure_core_options_key_split
        ksplit.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t,
                           szp, szp, i32p]
        ksplit.restype = ctypes.c_int32
        fopt = lib.narwhal_pure_core_options_format_option
        fopt.argtypes = [ctypes.c_uint32, ctypes.c_char_p, ctypes.c_size_t, ctypes.c_uint32,
                         ctypes.c_int64, ctypes.c_double, ctypes.c_char_p, ctypes.c_size_t,
                         ctypes.c_void_p, ctypes.c_size_t, szp]
        fopt.restype = ctypes.c_int32
        rcoerce = lib.narwhal_pure_core_options_coerce
        rcoerce.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t, szp]
        rcoerce.restype = ctypes.c_int32
        return resolve, prompt, pbool, fbool, ksplit, fopt, rcoerce
    except (OSError, AttributeError) as error:
        raise RuntimeError('Required Rust option resolver unavailable; not replayed') from error


def _api():
    return _resolver(os.environ.get('NARWHAL_PURE_CORE'))


def _call_utf8(fn, *args, initial=256):
    cap = initial
    while cap <= 262144:
        buf = ctypes.create_string_buffer(cap)
        out_len = ctypes.c_size_t(0)
        rc = fn(*args, buf, cap, ctypes.byref(out_len))
        if rc == 0 and out_len.value <= cap:
            return buf.raw[:out_len.value].decode('utf-8')
        if rc == -3:
            cap *= 4
            continue
        raise RuntimeError(f'Invalid Rust option reply ({rc}); not replayed')
    raise RuntimeError('Rust option output exceeds limit; not replayed')


def _name_words(names):
    words = [len(names)]
    for name in names:
        folded = name.lower()
        if len(name) > 4096 or len(folded) > 4096:
            raise RuntimeError('Rust option name exceeds 4096 codepoints; not replayed')
        words.extend((len(name), *map(ord, name), len(folded), *map(ord, folded)))
        for ch in name:
            folded = ch.lower()
            words.extend((int(ch.isalpha()), len(folded), *map(ord, folded)))
        if len(words) > 1048576:
            raise RuntimeError('Rust option packet exceeds limit; not replayed')
    return tuple(words)


# Cache immutable host Unicode descriptors only, never options or mutable values.
_cached_names = lru_cache(maxsize=32)(_name_words)


def _resolve_names(names, text='', operation=1):
    names = tuple(names)
    if len(names) > 65536 or len(text) > 4096:
        raise RuntimeError('Rust option input exceeds limit; not replayed')
    pack = _cached_names if len(names) <= 256 and sum(map(len, names)) <= 2048 else _name_words
    folded = text.lower()
    words = array.array('I', pack(names))
    words.extend((len(text), int(text.isdigit()), len(folded), *map(ord, folded)))
    if words.itemsize != 4 or len(words) > 1048576 or len(folded) > 4096:
        raise RuntimeError('Rust option packet exceeds limit; not replayed')
    source = (ctypes.c_uint32 * len(words)).from_buffer(words)
    output = (ctypes.c_uint32 * len(names))()
    count = ctypes.c_size_t(len(names) + 1)
    rc = _api()[0](source, len(words), operation, output, len(names), ctypes.byref(count))
    if rc or count.value > len(names):
        raise RuntimeError(f'Invalid Rust option reply ({rc}); not replayed')
    result = list(output[:count.value])
    if operation == 0:
        if count.value != len(names) or any(
                pos != 0xffffffff and pos >= len(name)
                for name, pos in zip(names, result)):
            raise RuntimeError('Invalid Rust option key positions; not replayed')
    elif result != sorted(set(result)) or any(i >= len(names) for i in result):
        raise RuntimeError('Invalid Rust option indices; not replayed')
    return result


# option kinds
MODE = "mode"
TOGGLE = "toggle"
ENUM = "enum"
VALUE = "value"
KINDS = (MODE, TOGGLE, ENUM, VALUE)

# match outcomes
NONE = "none"
AMBIGUOUS = "ambiguous"
SET = "set"
BRANCH = "branch"
NEEDS_VALUE = "needs_value"
INVALID = "invalid"


class Option:
    """One command-line option holder (`MODE`, `TOGGLE`, `ENUM`, or `VALUE`)."""

    __slots__ = ("name", "kind", "default", "choices", "value_kind", "help")

    def __init__(self, name, kind, default=None, choices=(), value_kind="number",
                 help=""):  # noqa: A002
        if kind not in KINDS:
            raise ValueError(f"unknown option kind {kind!r} (expected one of {KINDS})")
        if kind == ENUM and not choices:
            raise ValueError(f"ENUM option {name!r} needs choices")
        if kind == ENUM and default is not None and default not in choices:
            raise ValueError(f"ENUM option {name!r} default {default!r} is not in {choices}")
        if kind == TOGGLE and default is not None and not isinstance(default, bool):
            raise ValueError(f"TOGGLE option {name!r} default must be bool")
        self.name = name
        self.kind = kind
        self.default = default
        self.choices = tuple(choices)
        self.value_kind = value_kind
        self.help = help

    def __repr__(self):  # pragma: no cover - debugging aid
        return f"Option({self.name!r}, {self.kind!r}, default={self.default!r})"


class Match:
    """The result of matching typed text against a command's options."""

    __slots__ = ("status", "option", "value", "message")

    def __init__(self, status, option=None, value=None, message=""):
        self.status = status
        self.option = option
        self.value = value
        self.message = message

    def __repr__(self):  # pragma: no cover - debugging aid
        name = self.option.name if self.option else None
        return f"Match({self.status!r}, {name!r}, value={self.value!r})"


# value parsing & coercion (owned by Rust options_coerce)

def parse_bool(text):
    """Parse Yes/No, On/Off, True/False, Y/N, 1/0 via Rust. None if unrecognised."""
    raw = str(text).encode('utf-8')
    out = ctypes.c_int32(-2)
    rc = _api()[2](raw, len(raw), ctypes.byref(out))
    if rc or out.value not in (-1, 0, 1):
        raise RuntimeError(f'Invalid Rust parse_bool reply ({rc}); not replayed')
    return None if out.value < 0 else bool(out.value)


def format_bool(value):
    """Render a toggle ('Yes' / 'No') via Rust."""
    return _call_utf8(_api()[3], 1 if value else 0, initial=16)


def coerce(option, raw, *, model_unit=None):
    """Coerce typed text into the option's value via Rust. Returns (value, error_or_None)."""
    payload = json.dumps({
        'name': str(option.name),
        'kind': option.kind,
        'value_kind': option.value_kind if option.value_kind in ('number', 'int') else 'text',
        'choices': [str(c) for c in option.choices],
        'raw': str(raw),
        'model_unit': model_unit,
    }).encode('utf-8')
    reply = json.loads(_call_utf8(_api()[6], payload, len(payload),
                                  initial=max(256, len(payload) * 2)))
    if not reply['ok']:
        return None, reply['error']
    if reply['kind'] == 'enum':
        return option.choices[reply['index']], None
    return reply['value'], None


# matching

def match(text, options, values=None):
    """Match one line of typed input against `options`."""
    if not options:
        return Match(NONE)
    raw = str(text).strip()
    if not raw:
        return Match(NONE)
    name_part, sep, value_part = raw.partition("=")
    name_part = name_part.strip()
    value_part = value_part.strip()
    if not name_part:
        return Match(NONE)
    hits = [options[i] for i in _resolve_names((o.name for o in options), name_part)]
    if not hits:
        return Match(NONE)
    if len(hits) > 1:
        names = ", ".join(o.name for o in hits)
        return Match(AMBIGUOUS, message=f"{name_part!r} is ambiguous ({names})")
    option = hits[0]
    if option.kind == MODE:
        if sep:
            return Match(INVALID, option, message=f"{option.name} does not take a value")
        return Match(BRANCH, option)
    if sep:
        value, err = coerce(option, value_part)
        if err:
            return Match(INVALID, option, message=err)
        return Match(SET, option, value)
    if option.kind == TOGGLE:
        current = (values or {}).get(option.name, option.default)
        return Match(SET, option, not bool(current))
    return Match(NEEDS_VALUE, option)


# prompt rendering (owned by Rust options_coerce + options_prompt)

def format_option(option, values=None):
    """Render one option (`Name` or `Name=Value`) via Rust."""
    name_b = str(option.name).encode('utf-8')
    val = (values or {}).get(option.name, option.default)
    tag, iv, fv, tb = 0, 0, 0.0, b''
    if val is not None:
        if option.kind == TOGGLE:
            tag, iv = 1, int(bool(val))
        elif isinstance(val, bool):
            tag, iv = 1, int(val)
        elif isinstance(val, int) and -(1 << 63) <= val < (1 << 63):
            tag, iv = 2, val
        elif isinstance(val, float):
            tag, fv = 3, val
        else:
            tag, tb = 4, str(val).encode('utf-8')
    return _call_utf8(_api()[5], _KIND_IDS[option.kind], name_b, len(name_b),
                      tag, iv, fv, tb, len(tb), initial=max(128, len(name_b) + len(tb) + 32))


def _prompt_segments(base, fields, labels, mode=0):
    base = base or ''
    fields = tuple(fields)
    if len(base) > 4096 or len(fields) > 65536:
        raise RuntimeError('Rust option prompt exceeds limit; not replayed')
    words = array.array('I', (len(base), *map(ord, base), len(fields)))
    for field in fields:
        if len(field) > 4096:
            raise RuntimeError('Rust option field exceeds limit; not replayed')
        words.extend((len(field), *map(ord, field)))
        if len(words) > 1048576:
            raise RuntimeError('Rust option prompt exceeds limit; not replayed')
    source = (ctypes.c_uint32 * len(words)).from_buffer(words)
    output = (ctypes.c_uint32 * (len(words) + 6 * len(fields) + 32))()
    count = ctypes.c_size_t(len(output) + 1)
    rc = _api()[1](source, len(words), mode, output, len(output), ctypes.byref(count))
    if rc or not 1 <= count.value <= len(output) or output[0] > 2 * len(fields) + 1:
        raise RuntimeError(f'Invalid Rust option prompt reply ({rc}); not replayed')
    segments, seen, pos = [], [], 1
    for _ in range(output[0]):
        if pos + 2 > count.value:
            raise RuntimeError('Truncated Rust option prompt; not replayed')
        label, length = output[pos:pos + 2]
        pos += 2
        if pos + length > count.value or label != 0xffffffff and label >= len(labels):
            raise RuntimeError('Invalid Rust option prompt span; not replayed')
        codepoints = output[pos:pos + length]
        if any(cp > 0x10ffff for cp in codepoints):
            raise RuntimeError('Invalid Rust option text; not replayed')
        text = ''.join(map(chr, codepoints))
        pos += length
        segments.append((text, None if label == 0xffffffff else labels[label]))
        if label != 0xffffffff:
            seen.append(label)
    if pos != count.value or seen != list(range(len(labels))):
        raise RuntimeError('Invalid Rust option prompt fields; not replayed')
    return segments


def format_prompt(base, options, values=None):
    """Native-assembled CAD prompt, including the trailing-colon convention."""
    return ''.join(text for text, _ in prompt_segments(base, options, values))


def prompt_segments(base, options, values=None):
    """Native-assembled text and original clickable option names."""
    options = tuple(options or ())
    return _prompt_segments(base, [format_option(o, values) for o in options],
                            [o.name for o in options])


def assign_keys(options):
    """Required native assignment; original Option identities stay in the host."""
    names = [o.name for o in (options or ())]
    positions = _resolve_names(names, operation=0)
    return {name: None if pos == 0xffffffff else name[pos]
            for name, pos in zip(names, positions)}


def key_split(text, key):
    """Split `text` at the first case-insensitive occurrence of `key` via Rust."""
    text = str(text)
    tb = text.encode('utf-8')
    kb = ('' if not key else str(key)).encode('utf-8')
    start, end, found = ctypes.c_size_t(0), ctypes.c_size_t(0), ctypes.c_int32(0)
    rc = _api()[4](tb, len(tb), kb, len(kb), ctypes.byref(start), ctypes.byref(end),
                   ctypes.byref(found))
    if rc or found.value not in (0, 1):
        raise RuntimeError(f'Invalid Rust key_split reply ({rc}); not replayed')
    if not found.value:
        return None
    return (text[:start.value], text[start.value:end.value], text[end.value:])


def value_prompt(option):
    """Native-assembled value prompt for `option`."""
    return ''.join(text for text, _ in value_prompt_segments(option))


def value_prompt_segments(option):
    """Clickable choice labels preserve their original host objects."""
    if option.kind != ENUM:
        return [(f"{option.name}:", None)]
    return _prompt_segments(option.name, option.choices, option.choices, 1)


def defaults(options):
    """Starting value dict for a command's options (MODE options hold none)."""
    return {o.name: o.default for o in (options or ()) if o.kind != MODE}
