"""Host glue for native command sessions (native/command_core, #203/#205).

Why Python: the document, OCCT masters and Undo snapshots are still Python-owned, so
the host side of an acknowledged effect must run here until #207/#234 move them.
This module only marshals records: Rust owns the protocol, parsing and messages.
The library is the shipped application core; there is no Python fallback.
"""
from __future__ import annotations

import ctypes
import weakref

from . import native_document_session

ABI = 1
COMMAND_POINT, COMMAND_DELETE, COMMAND_HIDE, COMMAND_LOCK, COMMAND_SHOW, COMMAND_UNLOCK = 1, 2, 3, 4, 5, 6
COMMAND_MOVE = 7
INPUT_ENTER, INPUT_CANCEL, INPUT_TEXT, INPUT_POINT = 1, 2, 3, 4
PROMPT, EFFECT, DONE, CANCELLED, FAILED = 1, 2, 3, 4, 5
EFFECT_CREATE_POINT, EFFECT_DELETE_OBJECTS = 1, 2
EFFECT_HIDE_OBJECTS, EFFECT_LOCK_OBJECTS, EFFECT_SHOW_HIDDEN, EFFECT_UNLOCK_LOCKED = 3, 4, 5, 6
EFFECT_TRANSLATE_OBJECTS = 7
APPLIED, FAILED_OUTCOME, CANCELLED_OUTCOME = 1, 2, 3
CAPACITY = 3
_TEXT = 4096
_Bytes = ctypes.POINTER(ctypes.c_uint8)


class _Session(ctypes.Structure):
    _fields_ = [("slot", ctypes.c_uint32), ("generation", ctypes.c_uint32)]


class _Text(ctypes.Structure):
    _fields_ = [("text", _Bytes), ("len", ctypes.c_size_t)]


class _Names(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("effect", ctypes.c_uint64),
                ("count", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("names", _Bytes), ("names_capacity", ctypes.c_size_t), ("names_len", ctypes.c_size_t)]


class _Context(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("origin", ctypes.c_double * 3), ("xaxis", ctypes.c_double * 3),
                ("yaxis", ctypes.c_double * 3), ("zaxis", ctypes.c_double * 3),
                ("model_unit", _Bytes), ("model_unit_len", ctypes.c_size_t),
                ("selection", ctypes.c_void_p), ("selection_len", ctypes.c_size_t)]


class _Config(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("command", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("document_revision", ctypes.c_uint64), ("context", ctypes.POINTER(_Context))]


class _Result(ctypes.Structure):
    _fields_ = [("status", ctypes.c_int32), ("session", _Session)]


class _Input(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("document_revision", ctypes.c_uint64),
                ("kind", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("point", ctypes.c_double * 3), ("text", _Bytes), ("text_len", ctypes.c_size_t),
                ("context", ctypes.POINTER(_Context))]


class _Outcome(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("effect", ctypes.c_uint64),
                ("document_revision", ctypes.c_uint64), ("outcome", ctypes.c_uint32),
                ("reserved", ctypes.c_uint32), ("text", _Bytes), ("text_len", ctypes.c_size_t)]


class _Reply(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("document_revision", ctypes.c_uint64),
                ("transition", ctypes.c_uint32), ("effect_kind", ctypes.c_uint32),
                ("flags", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("effect", ctypes.c_uint64), ("effect_revision", ctypes.c_uint64),
                ("point", ctypes.c_double * 3),
                ("prompt", _Bytes), ("prompt_capacity", ctypes.c_size_t), ("prompt_len", ctypes.c_size_t),
                ("message", _Bytes), ("message_capacity", ctypes.c_size_t), ("message_len", ctypes.c_size_t)]


class CommandError(RuntimeError):
    """A native status other than OK; never converted into a command result."""


_library = None


def _lib():
    global _library
    if _library is None:
        lib = native_document_session.load_library()
        try:
            lib.nc_abi_version.restype = ctypes.c_uint32
            if lib.nc_abi_version() != ABI:
                raise CommandError("command-session ABI must be 1")
            lib.nc_session_create.argtypes = [ctypes.POINTER(_Config), ctypes.POINTER(_Reply)]
            lib.nc_session_create.restype = _Result
            for name, record in (("nc_session_feed", _Input), ("nc_session_resolve", _Outcome)):
                fn = getattr(lib, name)
                fn.argtypes = [_Session, ctypes.POINTER(record), ctypes.POINTER(_Reply)]
                fn.restype = ctypes.c_int32
            lib.nc_session_effect_names.argtypes = [_Session, ctypes.POINTER(_Names)]
            lib.nc_session_effect_names.restype = ctypes.c_int32
            lib.nc_session_destroy.argtypes = [_Session]
            lib.nc_session_destroy.restype = ctypes.c_int32
        except AttributeError as exc:
            raise CommandError("application core lacks the command-session exports") from exc
        _library = lib
    return _library


def _buffer(text):
    data = text.encode("utf-8")
    return (ctypes.c_uint8 * max(len(data), 1)).from_buffer_copy(data or b"\0"), len(data)


def _context(cplane, unit, selection=()):
    """The host facts for one call; `selection` is the selected objects' names."""
    unit_buffer, unit_len = _buffer(unit)
    names = [_buffer(name) for name in selection]
    texts = (_Text * len(names))(*[_Text(ctypes.cast(b, _Bytes), n) for b, n in names]) if names else None
    record = _Context(ABI, ctypes.sizeof(_Context), tuple(cplane.origin), tuple(cplane.xaxis),
                      tuple(cplane.yaxis), tuple(cplane.zaxis),
                      ctypes.cast(unit_buffer, _Bytes), unit_len,
                      ctypes.cast(texts, ctypes.c_void_p) if names else None, len(names))
    return record, (unit_buffer, names, texts)


class Reply:
    __slots__ = ("request", "revision", "transition", "effect", "effect_kind",
                 "effect_revision", "point", "prompt", "message")


def _call(fn, *args):
    """Call with reply buffers, retrying exactly once with the reported sizes."""
    capacity = (256, 256)
    for _attempt in range(2):
        prompt = (ctypes.c_uint8 * capacity[0])()
        message = (ctypes.c_uint8 * capacity[1])()
        out = _Reply(version=ABI, size=ctypes.sizeof(_Reply),
                     prompt=ctypes.cast(prompt, _Bytes), prompt_capacity=capacity[0],
                     message=ctypes.cast(message, _Bytes), message_capacity=capacity[1])
        status = fn(*args, ctypes.byref(out))
        if status == CAPACITY:
            capacity = (max(out.prompt_len, 1), max(out.message_len, 1))
            continue
        return status, out, bytes(prompt[:out.prompt_len]), bytes(message[:out.message_len])
    raise CommandError("command-session reply exceeded its reported size")


def _reply(out, prompt, message):
    reply = Reply()
    reply.request, reply.revision = out.request, out.document_revision
    reply.transition, reply.effect, reply.effect_kind = out.transition, out.effect, out.effect_kind
    reply.effect_revision, reply.point = out.effect_revision, tuple(out.point)
    reply.prompt, reply.message = prompt.decode("utf-8"), message.decode("utf-8") or None
    return reply


class Session:
    """One native command session; destroyed when the command object goes away."""

    def __init__(self, command, revision, cplane, unit, selection=()):
        lib = _lib()
        context, keep = _context(cplane, unit, selection)
        config = _Config(ABI, ctypes.sizeof(_Config), command, 0, revision, ctypes.pointer(context))
        result = None

        def create(out):
            nonlocal result
            result = lib.nc_session_create(ctypes.byref(config), out)
            return result.status

        status, out, prompt, message = _call(create)
        del keep
        if status:
            raise CommandError(f"nc_session_create failed ({status})")
        self._handle = _Session(result.session.slot, result.session.generation)
        self._request = 0
        self.first = _reply(out, prompt, message)
        self._finalizer = weakref.finalize(self, lib.nc_session_destroy, self._handle)

    def feed(self, kind, text, revision, cplane, unit, selection=(), point=(0.0, 0.0, 0.0)):
        """One input; `point` is the WORLD point of an INPUT_POINT (a pick or host default)."""
        self._request += 1
        context, keep = _context(cplane, unit, selection)
        data, length = _buffer(text)
        record = _Input(ABI, ctypes.sizeof(_Input), self._request, revision, kind, 0,
                        tuple(float(v) for v in point),
                        ctypes.cast(data, _Bytes) if length else None, length, ctypes.pointer(context))
        status, out, prompt, message = _call(_lib().nc_session_feed, self._handle, ctypes.byref(record))
        del keep
        if status:
            raise CommandError(f"nc_session_feed failed ({status})")
        return _reply(out, prompt, message)

    def resolve(self, effect, outcome, revision, text=""):
        # Native text is bounded and NUL-free; keep a valid UTF-8 prefix of the reason.
        text = (text or "").replace("\0", "\\0").encode("utf-8")[:_TEXT].decode("utf-8", "ignore")
        data, length = _buffer(text)
        record = _Outcome(ABI, ctypes.sizeof(_Outcome), effect.request, effect.effect, revision,
                          outcome, 0, ctypes.cast(data, _Bytes) if length else None, length)
        status, out, prompt, message = _call(_lib().nc_session_resolve, self._handle, ctypes.byref(record))
        if status:
            raise CommandError(f"nc_session_resolve failed ({status})")
        return _reply(out, prompt, message)

    def effect_names(self, effect):
        """The object names a DELETE_OBJECTS effect carries (read-only, #234)."""
        capacity = 4096
        for _attempt in range(2):
            buffer = (ctypes.c_uint8 * max(capacity, 1))()
            record = _Names(ABI, ctypes.sizeof(_Names), effect.request, effect.effect, 0, 0,
                            ctypes.cast(buffer, _Bytes), capacity, 0)
            status = _lib().nc_session_effect_names(self._handle, ctypes.byref(record))
            if status == CAPACITY:
                capacity = record.names_len
                continue
            if status:
                raise CommandError(f"nc_session_effect_names failed ({status})")
            if record.count == 0:
                return []
            return bytes(buffer[:record.names_len]).decode("utf-8").split("\0")
        raise CommandError("effect names exceeded their reported size")

    def executor_args(self, effect):
        """`(slot, generation, request, effect)` for a native executor's claim (#234)."""
        return (self._handle.slot, self._handle.generation, effect.request, effect.effect)

    def close(self):
        self._finalizer()


def library_path():
    """The loaded application-core path, so a native executor binds the SAME copy."""
    return _lib()._name
