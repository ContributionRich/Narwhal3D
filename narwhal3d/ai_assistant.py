"""Pure state and security boundary for Narwhal 3D's AI Assistant.

This module deliberately performs no network requests and executes no commands. It builds
bounded provider-neutral request data and turns a narrowly-shaped JSON object into a
reviewable :class:`ToolProposal`. Legacy string proposals are compatibility data,
not executable commands. The chat uses WorkflowSession's native typed batch policy:
Review requires local batch approval; explicitly enabled Build executes validated
modeling steps through ai_modeling's main-thread SDK adapter. Legacy individual
primitive prototype routes remain disabled; they are not the batch executor.

Raw API keys never enter these dataclasses. Provider adapters may read the named
environment variable at send time, but persistent, document, report, and debug state sees
only whether a credential is configured.
"""
from __future__ import annotations

import ipaddress
import json
from dataclasses import dataclass, field
from typing import Any, Iterable, Mapping
from urllib.parse import urlsplit, urlunsplit

from . import native_text_layout as _ntl, textfield

PROVIDERS = (
    ("openai", "OpenAI Chat Completions"),
    ("anthropic", "Anthropic"),
    ("openai_compatible", "OpenAI-compatible / LM Studio"),
    ("openai_responses", "OpenAI Responses"),
)
_PROVIDER_IDS = frozenset(provider_id for provider_id, _label in PROVIDERS)
DEFAULT_ENDPOINTS = {
    "openai": "https://api.openai.com/v1",
    "openai_responses": "https://api.openai.com/v1",
    "anthropic": "https://api.anthropic.com",
    "openai_compatible": "http://127.0.0.1:1234/v1",
}
DEFAULT_CREDENTIAL_ENVS = {
    "openai": "OPENAI_API_KEY",
    "openai_responses": "OPENAI_API_KEY",
    "anthropic": "ANTHROPIC_API_KEY",
    "openai_compatible": "LM_STUDIO_API_KEY",
}

MAX_INPUT_CHARS = 8_000
MAX_MESSAGE_CHARS = 16_000
MAX_MESSAGES = 100
MAX_CONTEXT_CHARS = 24_000
MAX_TOOL_LINES = 32
MAX_TOOL_LINE_CHARS = 256
MAX_TOOL_SUMMARY_CHARS = 512

STATUSES = frozenset((
    "disconnected", "configured", "connected", "sending", "error", "awaiting_approval",
))
TURN_INTENTS = frozenset(("normal", "inspect"))
_FORBIDDEN_COMMANDS = frozenset((
    "python", "exec", "eval", "runscript", "runpythonscript", "shell", "system",
))
_SHELL_MARKERS = (";", "&&", "||", "`", "$(", "${", "\x00")


@dataclass(frozen=True)
class ProviderConfig:
    """Public provider settings. Contains credential *status*, never a credential."""

    provider_id: str = "openai_compatible"
    model: str = ""
    endpoint: str = DEFAULT_ENDPOINTS["openai_compatible"]
    credential_env: str = DEFAULT_CREDENTIAL_ENVS["openai_compatible"]
    credential_configured: bool = False
    allow_insecure_remote: bool = False

    def __post_init__(self):
        if self.provider_id not in _PROVIDER_IDS:
            raise ValueError(f"unsupported AI provider: {self.provider_id}")
        if len(self.model) > 200 or any(ord(ch) < 32 for ch in self.model):
            raise ValueError("invalid AI model name")
        if not self.credential_env or not self.credential_env.replace("_", "A").isalnum():
            raise ValueError("credential_env must be an environment-variable name")


@dataclass(frozen=True)
class ChatMessage:
    role: str
    text: str

    def __post_init__(self):
        if self.role not in ("user", "assistant", "status"):
            raise ValueError(f"invalid chat role: {self.role}")
        clean = _clean_text(self.text, MAX_MESSAGE_CHARS)
        object.__setattr__(self, "text", clean)


# UI-only eviction notice for the existing host list, never provider replay data.
# Python owns this list's Blender presentation; native conversation bounds are unchanged.
OMITTED_MESSAGES_NOTICE = (
    'Earlier chat rows were omitted from this display. This is not the complete '
    'conversation or evidence of completed work. Native provider replay has separate limits.')


@dataclass(frozen=True)
class ToolProposal:
    """Validated but deliberately non-executable command-line proposal."""

    lines: tuple[str, ...]
    summary: str
    command_name: str


@dataclass
class AssistantState:
    provider: ProviderConfig = field(default_factory=ProviderConfig)
    messages: list[ChatMessage] = field(default_factory=list)
    input_text: str = ""
    focus: bool = False
    include_selection: bool = True
    turn_intent: str = "normal"
    status: str = "disconnected"
    error: str = ""
    pending_proposal: ToolProposal | None = None
    extra: dict[str, Any] = field(default_factory=dict, repr=False)

    def __post_init__(self):
        if self.status not in STATUSES:
            raise ValueError(f"invalid assistant status: {self.status}")
        if self.turn_intent not in TURN_INTENTS:
            raise ValueError(f"invalid turn intent: {self.turn_intent}")
        self.input_text = _clean_text(self.input_text, MAX_INPUT_CHARS)
        if len(self.messages) > MAX_MESSAGES:
            self.extra['messages_omitted'] = True
        self.messages = list(self.messages[-MAX_MESSAGES:])

    def add_message(self, role: str, text: str) -> ChatMessage:
        message = ChatMessage(role, text)
        self.messages.append(message)
        if len(self.messages) > MAX_MESSAGES:
            del self.messages[:-MAX_MESSAGES]
            self.extra['messages_omitted'] = True
        return message

    def new_chat(self):
        workflow = self.extra.get("workflow")
        if workflow is not None:
            workflow.invalidate("new_chat")
        self.messages.clear()
        self.extra.pop('messages_omitted', None)
        self.input_text = ""
        self.error = ""
        self.pending_proposal = None
        self.status = "configured" if self.provider.model else "disconnected"
        field_of(self).set_text("")


def _clean_text(value: object, limit: int) -> str:
    text = str(value).replace("\r\n", "\n").replace("\r", "\n")
    text = "".join(ch for ch in text if ch in "\n\t" or ch.isprintable())
    return text[:limit]


def field_of(state: AssistantState) -> textfield.TextField:
    """Return the bounded multiline editor backing ``state.input_text``."""
    editor = state.extra.get("field")
    if editor is None:
        editor = textfield.TextField(state.input_text, multiline=True,
                                     max_chars=MAX_INPUT_CHARS)
        state.extra["field"] = editor
    elif editor.text != state.input_text:
        editor.set_text(state.input_text)
    return editor


def set_provider(provider_id: str, model: str = "", endpoint: str | None = None,
                 credential_env: str | None = None, credential_configured: bool = False,
                 allow_insecure_remote: bool = False) -> ProviderConfig:
    """Construct checked public settings without accepting a raw key argument."""
    if provider_id not in _PROVIDER_IDS:
        raise ValueError(f"unsupported AI provider: {provider_id}")
    config = ProviderConfig(
        provider_id=provider_id,
        model=str(model).strip(),
        endpoint=endpoint or DEFAULT_ENDPOINTS[provider_id],
        credential_env=credential_env or DEFAULT_CREDENTIAL_ENVS[provider_id],
        credential_configured=bool(credential_configured),
        allow_insecure_remote=bool(allow_insecure_remote),
    )
    validate_endpoint(config.endpoint, config.allow_insecure_remote)
    return config


def credential_status(config: ProviderConfig, environ: Mapping[str, str]) -> ProviderConfig:
    """Return config with a boolean environment-key status; never retain its value."""
    configured = bool(environ.get(config.credential_env, ""))
    return ProviderConfig(
        provider_id=config.provider_id,
        model=config.model,
        endpoint=config.endpoint,
        credential_env=config.credential_env,
        credential_configured=configured,
        allow_insecure_remote=config.allow_insecure_remote,
    )


def masked_credential(config: ProviderConfig) -> str:
    return "Configured (hidden)" if config.credential_configured else "Not configured"


def _is_loopback(hostname: str) -> bool:
    host = hostname.rstrip(".").lower()
    if host == "localhost" or host.endswith(".localhost"):
        return True
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False


def validate_endpoint(endpoint: str, allow_insecure_remote: bool = False) -> str:
    """Validate and normalize an HTTP(S) provider endpoint.

    Plain HTTP is accepted for loopback model servers. Sending over plain HTTP to a
    non-loopback host requires an explicit opt-in because prompts, selection context, and
    credentials would otherwise cross the network unencrypted.
    """
    value = str(endpoint).strip()
    parsed = urlsplit(value)
    if parsed.scheme not in ("http", "https") or not parsed.hostname:
        raise ValueError("AI endpoint must be an http:// or https:// URL")
    if parsed.username is not None or parsed.password is not None:
        raise ValueError("AI endpoint must not contain credentials")
    if parsed.query or parsed.fragment:
        raise ValueError("AI endpoint must not contain a query or fragment")
    try:
        port = parsed.port
    except ValueError as exc:
        raise ValueError("AI endpoint has an invalid port") from exc
    if parsed.scheme == "http" and not _is_loopback(parsed.hostname) \
            and not allow_insecure_remote:
        raise ValueError("remote AI endpoints require HTTPS or explicit insecure opt-in")
    host = parsed.hostname.lower()
    if ":" in host:
        host = f"[{host}]"
    netloc = host + (f":{port}" if port is not None else "")
    path = parsed.path.rstrip("/")
    return urlunsplit((parsed.scheme, netloc, path, "", ""))


def metadata_permission(config: ProviderConfig) -> dict:
    """Remember the data recipient, not a model/document or any credentials."""
    return {'version': 1, 'provider_id': config.provider_id,
            'endpoint': validate_endpoint(config.endpoint, config.allow_insecure_remote),
            'credential_env': config.credential_env,
            'allow_insecure_remote': config.allow_insecure_remote}


def connection_label(state: AssistantState) -> str:
    """HTTP chat has no persistent connection; report configuration/last outcome."""
    if state.status == 'sending':
        return 'Sending...'
    if state.status == 'awaiting_approval':
        return 'Awaiting your approval'
    if state.status == 'awaiting_review':
        return 'Awaiting your review'
    if state.status == 'error':
        return 'Request failed'
    key = (metadata_permission(state.provider), state.provider.model)
    if state.extra.get('last_successful_provider') == key:
        return 'Ready · Last request succeeded'
    return 'Ready to send' if state.provider.model else 'Choose a model in Settings'


def _bounded_context(context: object) -> Any:
    if context is None:
        return None
    try:
        encoded = json.dumps(context, ensure_ascii=False, separators=(",", ":"),
                             sort_keys=True)
    except (TypeError, ValueError) as exc:
        raise ValueError("selected-object context must be JSON-compatible") from exc
    if len(encoded) > MAX_CONTEXT_CHARS:
        raise ValueError(f"selected-object context exceeds {MAX_CONTEXT_CHARS} characters")
    return json.loads(encoded)


def build_request(state: AssistantState, selected_context: object = None) -> dict[str, Any]:
    """Build secret-free provider-neutral data for a future transport adapter."""
    endpoint = validate_endpoint(state.provider.endpoint,
                                 state.provider.allow_insecure_remote)
    messages = [{"role": item.role, "content": item.text}
                for item in state.messages if item.role in ("user", "assistant")]
    request = {
        "provider": state.provider.provider_id,
        "model": state.provider.model,
        "endpoint": endpoint,
        "messages": messages,
    }
    if state.include_selection:
        context = _bounded_context(selected_context)
        if context is not None:
            request["context"] = context
    return request


def submit_input(state: AssistantState, selected_context: object = None) -> dict[str, Any] | None:
    """Move non-empty input into chat and return request data; does not send it."""
    text = _clean_text(state.input_text, MAX_INPUT_CHARS).strip()
    if not text:
        return None
    state.add_message("user", text)
    state.input_text = ""
    field_of(state).set_text("")
    state.status = "configured"
    state.error = ""
    return build_request(state, selected_context)


def _checked_line(value: object) -> str:
    if not isinstance(value, str):
        raise ValueError("every tool line must be text")
    line = value.strip()
    if not line or len(line) > MAX_TOOL_LINE_CHARS or "\n" in line or "\r" in line:
        raise ValueError("tool line is empty, multiline, or too long")
    if any(marker in line for marker in _SHELL_MARKERS):
        raise ValueError("shell syntax is not allowed in tool proposals")
    return line


def parse_tool_proposal(payload: str, command_names: Iterable[str]) -> ToolProposal:
    """Parse strict JSON into a proposal after validating its first command token.

    ``command_names`` must be the caller's explicit safe command allowlist. Remaining
    lines are command responses and are still bounded/shell-free, but are not interpreted
    here. This function never imports the registry and never executes anything.
    """
    try:
        raw = json.loads(payload)
    except (TypeError, json.JSONDecodeError) as exc:
        raise ValueError("tool proposal must be one JSON object") from exc
    if not isinstance(raw, dict) or set(raw) != {"type", "lines", "summary"}:
        raise ValueError("tool proposal must contain only type, lines, and summary")
    if raw["type"] != "command":
        raise ValueError("unsupported tool proposal type")
    lines_value = raw["lines"]
    if not isinstance(lines_value, list) or not (1 <= len(lines_value) <= MAX_TOOL_LINES):
        raise ValueError(f"tool proposal needs 1..{MAX_TOOL_LINES} lines")
    lines = tuple(_checked_line(value) for value in lines_value)
    if any(ch.isspace() for ch in lines[0]):
        raise ValueError("the first tool line must be one command name")
    allowed = {str(name).lower(): str(name) for name in command_names}
    command = allowed.get(lines[0].lower())
    if command is None or command.lower() in _FORBIDDEN_COMMANDS:
        raise ValueError(f"command is not allowlisted: {lines[0]}")
    if not isinstance(raw["summary"], str):
        raise ValueError("tool proposal needs a text summary")
    summary = _clean_text(raw["summary"], MAX_TOOL_SUMMARY_CHARS).strip()
    if not summary:
        raise ValueError("tool proposal needs a text summary")
    return ToolProposal(lines=lines, summary=summary, command_name=command)


def stage_tool_proposal(state: AssistantState, payload: str,
                        command_names: Iterable[str]) -> ToolProposal:
    """Store a validated proposal for UI review without executing it."""
    proposal = parse_tool_proposal(payload, command_names)
    state.pending_proposal = proposal
    state.status = "awaiting_approval"
    return proposal


def reject_tool_proposal(state: AssistantState):
    state.pending_proposal = None
    state.status = "configured" if state.provider.model else "disconnected"


def public_state(state: AssistantState) -> dict[str, Any]:
    """Serializable diagnostics safe for logs/reports/documents."""
    return {
        "provider": state.provider.provider_id,
        "model": state.provider.model,
        "endpoint": validate_endpoint(state.provider.endpoint,
                                      state.provider.allow_insecure_remote),
        "credential": masked_credential(state.provider),
        "message_count": len(state.messages),
        "include_selection": state.include_selection,
        "status": state.status,
        "has_pending_proposal": state.pending_proposal is not None,
    }


# ---------------------------------------------------------------------------
# Pure right-dock layout and multiline input behavior
# ---------------------------------------------------------------------------
BOX_PAD = 10
LINE_H = 14


def panel_layout(body: tuple[float, float, float, float], scale: float = 1.0):
    """Responsive boxes for the visible Assistant shell, in region coordinates."""
    x0, y0, x1, y1 = body
    s = max(0.5, float(scale))
    pad, gap = min(10 * s, max(0, x1 - x0) / 2), 7 * s
    left, right = x0 + pad, max(x0 + pad, x1 - pad)
    height = max(0, y1 - y0)
    top_pad, bottom_pad = min(9 * s, height / 2), min(11 * s, height / 2)
    available = max(0, height - top_pad - bottom_pad)
    heights = {'title': 23*s, 'connection': 27*s, 'context': 0,
               'transcript': 0, 'input': 86*s, 'status': 29*s, 'buttons': 32*s}
    # The owner requested automatic selection context, not an opt-in checkbox.
    # Retain a collapsed compatibility box for older UI probe clients.
    active = [key for key in heights if key != 'context']

    def required():
        return sum(heights.values()) + max(0, len(active) - 1) * gap

    # OURS compact fallback: shrink the composer before hiding informational rows.
    # Draw and hit-testing share these zero-height boxes; controls never overlap.
    heights['input'] -= min(50*s, max(0, required() - available))
    for key in ('title', 'connection', 'status', 'input'):
        if required() <= available:
            break
        heights[key] = 0
        active.remove(key)
    if required() > available:
        active.remove('transcript')
        heights['buttons'] = min(32*s, available)
    heights['transcript'] = max(0, available - required())
    result = {}
    top = y1 - top_pad
    for key in heights:
        bottom = top - heights[key]
        result[key] = (left, bottom, right, top)
        if key in active:
            top = bottom - (gap if key != active[-1] else 0)
    button_box = result['buttons']
    width = max(0.0, right - left)
    button_gap = min(6*s, width / 2)
    button_w = max(0.0, (width - 2 * button_gap) / 3)
    result['buttons'] = [(name, (left + i*(button_w+button_gap), button_box[1],
                                left + i*(button_w+button_gap)+button_w, button_box[3]))
                         for i, name in enumerate(('send', 'new', 'settings'))]
    title = result['title']
    result['mode_toggle'] = (right - min(68*s, width*0.42), title[1], right,
                             min(title[3], title[1] + 20*s)) if width >= 112*s else (right, title[1], right, title[1])
    return result


def _inside(rect, x: float, y: float) -> bool:
    return rect[0] <= x < rect[2] and rect[1] <= y < rect[3]


def panel_hit(layout, x: float, y: float):
    if _inside(layout["input"], x, y):
        return "input", None
    for button_id, rect in layout.get("buttons", ()):
        if _inside(rect, x, y):
            return "button", button_id
    if _inside(layout.get('mode_toggle', (0, 0, 0, 0)), x, y):
        return 'button', 'mode'
    return None


def transcript_row_count(box, scale: float = 1.0) -> int:
    """Number of complete text rows wholly inside a transcript rectangle."""
    s = max(0.5, float(scale))
    height = max(0.0, box[3] - box[1] - 8 * s)
    return max(0, int(height // (LINE_H * s)))


def _layout(state: AssistantState, width: float, measure, scale: float | None = None):
    editor = field_of(state)
    t_rev = int(getattr(getattr(getattr(editor, "_native", None), "state", None), "text_revision", 1) or 1)
    if measure is not state.extra.get("_text_measure_ref"):
        state.extra["_text_measure_ref"] = measure
        state.extra["_text_measure_gen"] = int(state.extra.get("_text_measure_gen", 0)) + 1
    f_rev = max(1, int(state.extra.get("_text_measure_gen", 1)))
    s = max(0.5, float(state.extra.get("_text_scale", 1.0) if scale is None else scale))
    ep = _ntl.TextMetricEpoch(1, f_rev, 11.0, s, 1, 1, max(1, t_rev), float(width))
    sess = state.extra.get("_text_layout_session")
    if sess is None:
        sess = state.extra["_text_layout_session"] = _ntl.NativeTextLayoutSession(ep)
    elif sess.epoch != ep:
        sess.set_epoch(ep)
    return sess, ep


def input_view(state: AssistantState, box, measure, scale: float = 1.0):
    """Wrapped input geometry shared by drawing and caret hit-testing."""
    s = max(0.5, float(scale))
    state.extra["_text_scale"] = s
    editor = field_of(state)
    width = max(1.0, box[2] - box[0] - 2 * BOX_PAD * s)
    sess, ep = _layout(state, width, measure, s)
    spans = sess.wrap_spans(editor.text, width, measure, epoch=ep)
    line_h = LINE_H * s
    rows = max(1, int(max(0.0, box[3] - box[1] - 2 * BOX_PAD * s) // line_h))
    _cx, caret_line = sess.caret_xy(spans, editor.text, editor.caret, measure, epoch=ep)
    first = max(0, min(caret_line, len(spans) - rows))
    return {"spans": spans, "first": first, "rows": rows, "line_h": line_h,
            "x0": box[0] + BOX_PAD * s, "top": box[3] - BOX_PAD * s,
            "width": width, "scale": s, "epoch": ep, "session": sess}


def input_index_at(state: AssistantState, view, x: float, y: float, measure) -> int:
    editor = field_of(state)
    line = view["first"] + int((view["top"] - y) // view["line_h"])
    sess, ep = _layout(state, view["width"], measure, view.get("scale"))
    return sess.index_at(view["spans"], editor.text, float(x) - float(view["x0"]), line, measure, epoch=ep)


def input_selection_rects(state: AssistantState, view, measure):
    editor = field_of(state)
    sel = editor.selection()
    if sel is None:
        return []
    sess, ep = _layout(state, view["width"], measure, view.get("scale"))
    return sess.selection_rects(view["spans"], editor.text, sel, measure, epoch=ep)


def input_caret_xy(state: AssistantState, view, measure):
    editor = field_of(state)
    sess, ep = _layout(state, view["width"], measure, view.get("scale"))
    return sess.caret_xy(view["spans"], editor.text, editor.caret, measure, epoch=ep)


def input_click(state: AssistantState, view, x: float, y: float, measure,
                shift: bool = False):
    state.focus = True
    editor = field_of(state)
    editor.set_caret(input_index_at(state, view, x, y, measure), select=shift)
    state.extra["dragging"] = True
    return "focus"


def input_drag(state: AssistantState, view, x: float, y: float, measure) -> bool:
    if not state.focus or not state.extra.get("dragging"):
        return False
    editor = field_of(state)
    before = editor.anchor, editor.caret
    editor.set_caret(input_index_at(state, view, x, y, measure), select=True)
    return before != (editor.anchor, editor.caret)


def input_release(state: AssistantState):
    state.extra.pop("dragging", None)


def input_key(state: AssistantState, kind: str, char: str = "", shift: bool = False,
              measure=None, width: float | None = None):
    """Edit focused chat input; Ctrl+Enter is represented by ``kind='submit'``."""
    if not state.focus:
        return None
    if kind == "esc":
        state.focus = False
        return "blur"
    if kind == "submit":
        return "submit"
    editor = field_of(state)
    result = "edited"
    if kind == "back":
        editor.backspace()
    elif kind == "delete":
        editor.delete()
    elif kind == "select_all":
        editor.select_all()
        result = "moved"
    elif kind in ("copy", "cut"):
        state.extra["clipboard"] = (editor.cut() if kind == "cut"
                                    else editor.selected_text())
        result = "edited" if kind == "cut" else "copy"
    elif kind in ("left", "right", "home", "end", "up", "down"):
        result = "moved"
        if kind == "left":
            editor.move(-1, select=shift)
        elif kind == "right":
            editor.move(1, select=shift)
        elif kind == "home":
            editor.home(select=shift)
        elif kind == "end":
            editor.end(select=shift)
        elif measure is not None and width is not None:
            sess, ep = _layout(state, float(width), measure)
            spans = sess.wrap_spans(editor.text, float(width), measure, epoch=ep)
            x_pos, line = sess.caret_xy(spans, editor.text, editor.caret, measure, epoch=ep)
            target = line + (-1 if kind == "up" else 1)
            if 0 <= target < len(spans):
                editor.set_caret(sess.index_at(spans, editor.text, x_pos, target, measure, epoch=ep),
                                 select=shift)
    else:
        addition = {"char": char, "enter": "\n", "paste": char}.get(kind)
        if addition is None:
            return None
        editor.insert(addition)
    state.input_text = editor.text
    return result


class WorkflowUnavailable(RuntimeError):
    """New workflow fails closed when its reviewed native backend is unavailable."""


_workflow_library_refreshes = {}


def _refresh_workflow_library(library_path):
    """Linux FFI glue: load a replaced native inode without unloading live sessions.

    dlopen caches the original pathname even after atomic replacement. A private
    snapshot gives the new library a distinct identity; old sessions keep their
    own library/handle. No provider path, new ABI, or Python execution fallback.
    """
    import ctypes
    import pathlib
    import shutil
    import sys
    import tempfile
    if sys.platform != 'linux':
        raise WorkflowUnavailable('native_modeling_update_required')
    path=pathlib.Path(library_path).resolve(strict=True)
    info=path.stat()
    key=(str(path),info.st_dev,info.st_ino,info.st_size,info.st_mtime_ns)
    if key in _workflow_library_refreshes:
        return _workflow_library_refreshes[key]
    if len(_workflow_library_refreshes)>=4 or not 0<info.st_size<=67108864:
        raise WorkflowUnavailable('native_modeling_update_required')
    folder=tempfile.TemporaryDirectory(prefix='narwhal-native-refresh-')
    try:
        snapshot=pathlib.Path(folder.name)/path.name
        shutil.copyfile(path,snapshot)
        lib=ctypes.CDLL(str(snapshot))
        lib._narwhal_snapshot_directory=folder
        lib._narwhal_source_path=str(path)
        _workflow_library_refreshes[key]=lib
        return lib
    except Exception:
        folder.cleanup()
        raise


def _load_workflow_library(library_path=None):
    """Trusted installed-path resolver shared by conversation and read-only adapters."""
    import ctypes
    import pathlib
    import platform
    import sys

    if library_path is None:
        root = pathlib.Path(__file__).resolve().parents[1]
        system = {"linux": "linux", "win32": "windows"}.get(sys.platform)
        arch = {"amd64": "x86_64", "aarch64": "arm64"}.get(platform.machine().lower(), platform.machine().lower())
        if system is None:
            raise WorkflowUnavailable("workflow_platform_not_validated")
        name = {"linux": "libnarwhal_automation.so",
                "windows": "narwhal_automation.dll"}[system]
        library_path = next((p for p in (
            root / "runtime" / f"{system}-{arch}" / "lib" / name,
            root / "runtime" / f"{system}-{arch}" / "bin" / name,
            root / "artifacts" / "automation" / f"{system}-{arch}" / name) if p.is_file()), None)
    if library_path is None:
        raise WorkflowUnavailable("native_workflow_not_installed")
    try:
        lib = ctypes.CDLL(str(library_path))
        lib.narwhal_workflow_abi.restype = ctypes.c_uint32
        if lib.narwhal_workflow_abi() != 1:
            raise ValueError
        revision=getattr(lib,'narwhal_workflow_api_revision',None)
        if revision is not None:
            revision.restype=ctypes.c_uint32
        if revision is None or revision()!=12:
            lib=_refresh_workflow_library(library_path)
            lib.narwhal_workflow_abi.restype=ctypes.c_uint32
            revision=getattr(lib,'narwhal_workflow_api_revision',None)
            if revision is not None:
                revision.restype=ctypes.c_uint32
            if lib.narwhal_workflow_abi()!=1 or revision is None or revision()!=12:
                raise WorkflowUnavailable('native_modeling_update_required')
        call = lib.narwhal_workflow_json
        call.argtypes = [ctypes.c_uint64, ctypes.c_char_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t]
        call.restype = ctypes.c_ssize_t
    except (OSError, AttributeError, ValueError):
        raise WorkflowUnavailable("native_workflow_unavailable") from None
    return lib


def workspace_layer_flags(layers, targets, *, library_path=None):
    """Read-only native calculation; no conversation, consent or document state created."""
    import ctypes
    WorkflowSession._main_thread()
    if len(layers) > 512 or len(targets) > 32:
        raise WorkflowUnavailable("layer_snapshot_limit")
    raw = json.dumps({"op": "workspace_layers", "layers": layers, "targets": targets},
                     ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode()
    if len(raw) > 131072:
        raise WorkflowUnavailable("layer_snapshot_limit")
    lib = _load_workflow_library(library_path)
    output = ctypes.create_string_buffer(524288)
    size = lib.narwhal_workflow_json(0, raw, len(raw), output, len(output))
    if not 0 < size <= len(output):
        raise WorkflowUnavailable("native_layer_flags_unavailable")
    result = json.loads(output.raw[:size])
    if result.get("status") != "layers":
        raise WorkflowUnavailable("native_layer_flags_unavailable")
    return result["flags"]


def workspace_groups(offset, limit, total_count, total_objects, groups, objects, *, prefix=False, library_path=None):
    """Read-only native group pagination/refusal calculation; no document state created."""
    import ctypes
    WorkflowSession._main_thread()
    if len(groups) > 32 or len(objects) > 10_000:
        raise WorkflowUnavailable("group_snapshot_limit")
    raw = json.dumps({
        "op": "workspace_groups",
        "prefix": prefix,
        "offset": offset,
        "limit": limit,
        "total_count": total_count,
        "total_objects": total_objects,
        "groups": groups,
        "objects": objects,
    }, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode()
    if len(raw) > 1_048_576:
        raise WorkflowUnavailable("group_snapshot_limit")
    lib = _load_workflow_library(library_path)
    output = ctypes.create_string_buffer(524288)
    size = lib.narwhal_workflow_json(0, raw, len(raw), output, len(output))
    if not 0 < size <= len(output):
        raise WorkflowUnavailable("native_groups_unavailable")
    result = json.loads(output.raw[:size])
    if result.get("status") != "groups":
        raise WorkflowUnavailable(result.get("code", "native_groups_unavailable"))
    return result["page"]


def _assert_strict_json_types(root):
    """Reject Python tuples/subclasses/cycles before json.dumps coerces them."""
    active = set()
    stack = [(root, False)]
    nodes = 0
    while stack:
        value, exiting = stack.pop()
        if exiting:
            active.discard(id(value))
            continue
        nodes += 1
        if nodes > 1024:
            raise WorkflowUnavailable("invalid_workspace_snapshot")
        if value is None or type(value) in (bool, int, float, str):
            continue
        if type(value) is list:
            vid = id(value)
            if vid in active:
                raise WorkflowUnavailable("invalid_workspace_snapshot")
            active.add(vid)
            stack.append((value, True))
            stack.extend((item, False) for item in value)
            continue
        if type(value) is dict:
            vid = id(value)
            if vid in active:
                raise WorkflowUnavailable("invalid_workspace_snapshot")
            active.add(vid)
            stack.append((value, True))
            for key, item in value.items():
                if type(key) is not str:
                    raise WorkflowUnavailable("invalid_workspace_snapshot")
                stack.append((item, False))
            continue
        raise WorkflowUnavailable("invalid_workspace_snapshot")


def validate_workspace_snapshot(snapshot, *, library_path=None):
    """Read-only native workspace snapshot schema check; no document state created."""
    import ctypes
    WorkflowSession._main_thread()
    _assert_strict_json_types(snapshot)
    raw = json.dumps({"op": "validate_workspace_snapshot", "snapshot": snapshot},
                     ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode("utf-8")
    if len(raw) > 1_048_576:
        raise WorkflowUnavailable("invalid_workspace_snapshot")
    lib = _load_workflow_library(library_path)
    output = ctypes.create_string_buffer(524_288)
    size = lib.narwhal_workflow_json(0, raw, len(raw), output, len(output))
    if not 0 < size <= len(output):
        raise WorkflowUnavailable("invalid_workspace_snapshot")
    result = json.loads(output.raw[:size].decode("utf-8"))
    if result.get("status") != "workspace_snapshot_validated":
        raise WorkflowUnavailable(result.get("code", "invalid_workspace_snapshot"))
    return result["snapshot"]


class WorkflowSession:
    """Thin main-thread orchestration around Rust-owned conversation policy.

    The existing chat wires lifetime/consent and polls finish() on the main thread.
    library_path is a trusted test/host injection, never a model argument. Legacy
    text-chat APIs remain for compatibility, not as a native-unavailable fallback.
    """

    def __init__(self, state, document_context, *, allow_reads=False, library_path=None):
        import threading

        self._main_thread()
        if state.extra.get("workflow") is not None:
            raise WorkflowUnavailable("workflow_already_attached")
        self._state = state
        self._document_context = self._context_id(document_context)
        self._allow_reads = bool(allow_reads)
        self._cancel_event = threading.Event()
        self._handle = 0
        self._disabled = False
        self._lib = _load_workflow_library(library_path)
        created = self._exchange({"op": "create", "binding": self._binding()})
        self._handle = created["handle"]
        state.extra["workflow"] = self

    @staticmethod
    def _context_id(value):
        if type(value) is not str or not value or len(value) > 256:
            raise WorkflowUnavailable("document_context_identity_required")
        return value

    @staticmethod
    def _main_thread():
        import threading
        if threading.current_thread() is not threading.main_thread():
            raise WorkflowUnavailable("workflow_requires_main_thread")

    def _binding(self, document_context=...):
        context = self._document_context if document_context is ... else self._context_id(document_context)
        config = self._state.provider
        return {"config": {"provider_id": config.provider_id, "model": config.model,
                           "endpoint": validate_endpoint(config.endpoint, config.allow_insecure_remote),
                           "credential_env": config.credential_env,
                           "allow_insecure_remote": config.allow_insecure_remote,
                           "include_selection": self._state.include_selection},
                "document_context": context,
                "allow_reads": self._allow_reads and context == self._document_context}

    def _exchange(self, data):
        import ctypes
        self._main_thread()
        if self._disabled and data.get("op") != "close":
            raise WorkflowUnavailable("workflow_disabled")
        raw = json.dumps(data, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode()
        if len(raw) > 1_048_576:
            raise WorkflowUnavailable("workflow_input_limit")
        output = ctypes.create_string_buffer(524_288)
        size = self._lib.narwhal_workflow_json(self._handle, raw, len(raw), output, len(output))
        if size < 0 or size > len(output):
            raise WorkflowUnavailable("workflow_backend_failed")
        result = json.loads(output.raw[:size])
        if result.get("status") == "failed" and "token" not in result:
            error = WorkflowUnavailable(result.get("code", "workflow_backend_failed"))
            error.diagnostic = result.get("diagnostic", {"category": "local_rejection", "automatic_retry": False})
            if result.get("violation") is not None:
                error.violation = result["violation"]
            raise error
        return result

    def set_turn_intent(self, intent):
        """Trusted local turn intent choice; policy and invalidation live in Rust."""
        self._main_thread()
        result = self._exchange({"op": "turn_intent", "intent": intent})
        if result.get("invalidated"):
            self._cancel_event.set()
            self._state.status = "configured" if self._state.provider.model else "disconnected"
        self._state.turn_intent = result["intent"]
        return result

    def prepare(self, document_context, *, user_text=None, context=None,
                timeout_ms=None, max_tokens=8192, continuation=False,
                tool_subset=None, catalog_digest=None, intent=None):
        from .ai_transport import PreparedTurn
        from dataclasses import replace
        import threading

        self._main_thread()
        if timeout_ms is None:
            # Negotiate bounded waits with the loaded backend; never infer them
            # from the provider/model name or permit an unbounded UI wait.
            limit = self.public_workflow_state().get('request_timeout_max_ms', 120_000)
            if type(limit) is not int or not 1 <= limit <= 300_000:
                raise WorkflowUnavailable('native_workflow_limits_invalid')
            timeout_ms = limit
        context_id = self._context_id(document_context)
        if context_id != self._document_context:
            self._allow_reads = False
        self._document_context = context_id
        if getattr(self, "_active_binding", None) != self._binding():
            self._cancel_event.set()
        text = None if continuation else (self._state.input_text if user_text is None else user_text)
        if not self._state.include_selection:
            context = None
        effective_intent = intent if intent is not None else (
            None if continuation or self._state.turn_intent == "normal" else self._state.turn_intent
        )
        payload = {"op": "begin", "binding": self._binding(), "text": text,
                   "context": context, "timeout_ms": timeout_ms, "max_tokens": max_tokens}
        if tool_subset is not None:
            payload["tool_subset"] = list(tool_subset) if isinstance(tool_subset, tuple) else tool_subset
        if catalog_digest is not None:
            payload["catalog_digest"] = catalog_digest
        if effective_intent is not None:
            payload["intent"] = effective_intent
        ready = self._exchange(payload)
        if "turn_intent" in ready:
            self._state.turn_intent = ready["turn_intent"]
        self._cancel_event = threading.Event()
        self._active_binding = ready["binding"]
        if text is not None:
            self._state.add_message("user", text)
            self._state.input_text = ""
            field_of(self._state).set_text("")
        self._state.status = "sending"
        return PreparedTurn(replace(self._state.provider), ready, self._cancel_event,
                            native_lib=self._lib, native_handle=self._handle)

    def finish(self, receipt, document_context):
        """Only this main-thread gate may publish a worker's answer into the chat."""
        self._main_thread()
        if self._disabled or not self._handle:
            return {"status": "stale"}
        completion = {"op": "complete", "token": receipt.token,
                      "binding": self._binding(document_context), "raw": receipt.raw,
                      "failure": receipt.failure,
                      "physical_http_cancelled": bool(getattr(receipt, "physical_http_cancelled", False))}
        try:
            result = self._exchange(completion)
        except WorkflowUnavailable as exc:
            if str(exc) != "workflow_input_limit":
                raise
            # Retire the matching pending request even when its envelope cannot
            # cross the ABI; never leave the conversation permanently pending.
            completion.update(raw=None, failure="response_too_large")
            result = self._exchange(completion)
        status = result["status"]
        if status == "stale":
            return result
        if status in ("completed", "tool_calls"):
            # Rust owns display bounds/notice; older libraries retain their
            # original envelope. Python only routes native projection to UI rows.
            view = result.get("presentation")
            text = view["text"] if view is not None else result["response"]["text"]
            if text:
                self._state.add_message("assistant", text)
            if view is not None and view["notice"]:
                self._state.add_message("status", view["notice"])
            self._state.status = "connected"
            self._state.extra['last_successful_provider'] = (
                metadata_permission(self._state.provider), self._state.provider.model)
            self._state.error = ""
        elif status == 'retryable_provider_limit':
            self._state.status = 'sending'
            self._state.error = ''
        else:
            self._state.status = "error"
            self._state.error = result.get("code", status)
        return result

    def poll_timeout(self):
        """Main's timer can expire logical work even while urllib is still blocked."""
        result = self._exchange({"op": "poll"})
        if result["status"] == "timeout":
            self._cancel_event.set()
            self._state.status = "error"
            self._state.error = "timeout"
        return result

    def record_results(self, token, results, document_context):
        self._main_thread()
        return self._exchange({"op": "results", "token": token,
                               "binding": self._binding(document_context), "results": results})

    def diagnostics(self):
        """Bounded native structural trace, never a dump of provider requests/history."""
        self._main_thread()
        return self._exchange({'op':'diagnostics'})

    def public_workflow_state(self):
        """Bounded Rust counters/categories, not a persistent HTTP connection claim."""
        return self._exchange({"op": "state"})

    def modeling_exchange(self, op, document_context, **fields):
        """Trusted main-thread batch authority/receipt adapter, not a model tool."""
        self._main_thread()
        scope_ops = ('set_modeling_scope', 'revoke_modeling_scope', 'modeling_scope_state')
        if op not in ('modeling_mode', 'stage_modeling', 'decide_modeling',
                      'consume_modeling', 'modeling_publication', 'modeling_result', 'modeling_impact_report') + scope_ops:
            raise WorkflowUnavailable('unsupported_modeling_exchange')
        if op not in ('modeling_mode', 'modeling_result', 'modeling_scope_state'):
            fields['binding'] = self._binding(document_context)
        try:
            return self._exchange(dict(op=op, **fields))
        except WorkflowUnavailable as exc:
            if op in scope_ops and str(exc) == 'invalid_request':
                raise WorkflowUnavailable('scoped_authority_unavailable') from exc
            raise

    def stage_primitive_prototype(self, owner, document_context, arguments, context):
        """Development-only gate; not registered in any live tool catalog."""
        return self._exchange({'op':'stage_primitive_prototype','owner':owner,
            'binding':self._binding(document_context),'arguments':arguments,'context':context})

    def decide_primitive_prototype(self, proposal, document_context, current, *, accepted=False):
        return self._exchange({'op':'decide_primitive_prototype','proposal':proposal,
            'binding':self._binding(document_context),'current':current,'accepted':accepted})

    def check_primitive_geometry(self, arguments, facts):
        return self._exchange({'op':'check_primitive_geometry','arguments':arguments,'facts':facts})

    def take_primitive_prototype(self, proposal, document_context, current):
        return self._exchange({'op':'take_primitive_prototype','proposal':proposal,
            'binding':self._binding(document_context),'current':current})

    def _accepted_review_exchange(self, data):
        """Trusted-host adapter; never a provider tool or automatic approval."""
        try:
            return self._exchange(data)
        except WorkflowUnavailable as exc:
            if str(exc) == 'invalid_request':
                raise WorkflowUnavailable('accepted_review_unavailable') from exc
            raise

    def stage_accepted_review(self, owner, call_id, document_context, context):
        return self._accepted_review_exchange({'op': 'stage_accepted_review',
            'owner': owner, 'call_id': call_id, 'binding': self._binding(document_context),
            'context': context})

    def accepted_review_state(self, owner, call_id, document_context):
        return self._accepted_review_exchange({'op': 'accepted_review_state',
            'owner': owner, 'call_id': call_id, 'binding': self._binding(document_context)})

    def decide_accepted_review(self, token, action, document_context, current, *, accepted=False):
        """A separate human decision; metadata consent is not action approval."""
        return self._accepted_review_exchange({'op': 'decide_accepted_review',
            'token': token, 'action': action, 'binding': self._binding(document_context),
            'current': current, 'allow': accepted})

    def consume_accepted_review(self, token, document_context, current):
        return self._accepted_review_exchange({'op': 'consume_accepted_review',
            'token': token, 'binding': self._binding(document_context), 'current': current})

    def record_review_publication(self, token, outcome, document_context):
        """Actual publisher callback only, not provider/read-tool supplied facts."""
        return self._accepted_review_exchange({'op': 'record_review_publication',
            'token': token, 'binding': self._binding(document_context), 'outcome': outcome})

    def accepted_review_result(self, owner, call_id, document_context):
        return self._accepted_review_exchange({'op': 'accepted_review_result',
            'owner': owner, 'call_id': call_id, 'binding': self._binding(document_context)})

    def validate_plan(self, plan):
        """Native schema validation only; never approval, execution or verification."""
        return self._exchange({"op": "validate_plan", "plan": plan})

    def operation_catalog(self):
        return self._exchange({"op": "catalog"})

    def read_tool_result(self, token, call_id, reader, document_context):
        """Resolve an accepted call in Rust, then read the existing main-thread API.

        reader is Main's trusted ApplicationReader, never supplied by model data.
        No operation/proposal can be dispatched through this read-only method.
        """
        from .automation_tools import ReadError, SAFE_ERRORS
        self._main_thread()
        plan = self._exchange({"op": "resolve_call", "token": token, "binding": self._binding(document_context), "call_id": call_id})
        if plan['kind'] == 'verify_geometry':
            from .automation_tools import measure_current_geometry
            app = getattr(reader, '_app', None)
            measurement = None
            if app is not None:
                try:
                    measurement = measure_current_geometry(app, plan['request']['object_id'])
                except Exception:
                    measurement = None
            output = self._exchange({
                'op': 'verify_geometry',
                'token': token,
                'binding': self._binding(document_context),
                'call_id': call_id,
                'measurement': measurement,
            })
            return {'call_id': call_id, 'output': output, 'is_error': False}
        if plan['kind'] == 'candidate_diff':
            try:
                output = self._exchange({'op': 'compare_candidates', **plan['arguments']})
                return {'call_id': call_id, 'output': output, 'is_error': False}
            except WorkflowUnavailable as exc:
                code = exc.args[0] if exc.args else 'candidate_diff_unavailable'
                return {'call_id': call_id, 'output': {'code': code, 'applied': False}, 'is_error': True}
        if plan['kind'] == 'curve_detail_page':
            from .ai_modeling import _CURVE_DETAIL_PAGE_CODES, curve_detail_page
            try:
                return dict(call_id=call_id,output=curve_detail_page(reader._app,self,**plan['arguments']),is_error=False)
            except (ValueError, WorkflowUnavailable) as exc:
                raw_code = exc.args[0] if exc.args and type(exc.args[0]) is str else ''
                code = raw_code if raw_code in _CURVE_DETAIL_PAGE_CODES else 'curve_detail_page_unavailable'
                return dict(call_id=call_id,output=dict(code=code,available=False,geometry_changed=False),is_error=True)
            except Exception:
                return dict(call_id=call_id,output=dict(code='curve_detail_page_unavailable',available=False,geometry_changed=False),is_error=True)
        if plan['kind'] == 'rail_pipe_design':
            return {"call_id": call_id, "output": plan["output"], "is_error": False}
        if plan['kind'] in ('curve_samples','curve_comparison'):
            from .ai_modeling import sample_curve, compare_curves_approx
            try:
                output = (sample_curve(reader._app,**plan['arguments']) if plan['kind']=='curve_samples' else
                          compare_curves_approx(reader._app,self,**plan['arguments']))
                return dict(call_id=call_id,output=output,is_error=False)
            except Exception:
                return dict(call_id=call_id,output=dict(code='curve_inspection_unavailable',available=False),is_error=True)
        if plan['kind'] == 'surface_samples':
            from .ai_modeling import sample_surface
            try:
                output = sample_surface(reader._app, self, document_context, **plan['arguments'])
                return dict(call_id=call_id, output=output, is_error=False)
            except Exception:
                return dict(call_id=call_id, output=dict(code='surface_samples_unavailable', available=False), is_error=True)
        if plan['kind'] == 'loft_input_report':
            from .ai_modeling import loft_input_report
            try:
                output = loft_input_report(reader._app, self, document_context, **plan['arguments'])
                return dict(call_id=call_id, output=output, is_error=False)
            except Exception:
                return dict(call_id=call_id, output=dict(code='loft_input_report_unavailable', available=False), is_error=True)
        if plan['kind'] == 'frame_objects':
            from .ai_modeling import frame_objects
            try:
                return dict(call_id=call_id,output=frame_objects(reader._app,self,**plan['arguments']),is_error=False)
            except Exception:
                return dict(call_id=call_id,output=dict(code='view_framing_unavailable',framed=False),is_error=True)
        if plan['kind'] == 'set_view':
            from .ai_modeling import set_view
            try:
                output = set_view(reader._app, self, **plan['arguments'])
                return dict(call_id=call_id, output=output, is_error=bool(output.get('is_error', False)))
            except Exception:
                return dict(call_id=call_id, output=dict(code='view_unavailable', applied=False, document_mutated=False, view_mutated=False), is_error=True)
        if plan['kind'] == 'select_objects':
            from .ai_modeling import select_objects
            try:
                return dict(call_id=call_id,output=select_objects(reader._app,self,**plan['arguments']),is_error=False)
            except ValueError as exc:
                code = exc.args[0] if exc.args and type(exc.args[0]) is str else 'selection_unavailable'
                return dict(call_id=call_id,output=dict(code=code,selected=False,camera_changed=False,document_mutated=False),is_error=True)
            except Exception:
                return dict(call_id=call_id,output=dict(code='selection_unavailable',selected=False,camera_changed=False,document_mutated=False),is_error=True)
        if plan['kind'] == 'viewport_capture':
            if not plan['allowed']:
                raise WorkflowUnavailable('viewport_sharing_requires_review')
            from .ai_modeling import capture_view
            try:
                output = capture_view(reader._app)
                return dict(call_id=call_id,output=output,is_error=False)
            except Exception:
                return dict(call_id=call_id,output=dict(code='viewport_capture_unavailable',available=False),is_error=True)
        if plan['kind'] == 'pinned_read':
            from .ai_modeling import execute_pinned_read
            app = getattr(reader, '_app', None)
            if app is None:
                return dict(call_id=call_id, output=dict(code='pinned_read_unavailable', available=False), is_error=True)
            try:
                output = execute_pinned_read(app, self, document_context, plan['arguments'])
            except Exception:
                output = dict(code='pinned_read_unavailable', available=False)
            return dict(call_id=call_id, output=output, is_error=output.get('status') not in ('ok', 'closed'))
        if plan['kind'] == 'recipe_lineage':
            from .ai_modeling import read_recipe_lineage
            try:
                output = read_recipe_lineage(reader._app, self, plan['arguments']['object_id'])
            except Exception:
                output = {'available': False, 'code': 'recipe_lineage_unavailable'}
            return {'call_id': call_id, 'output': output, 'is_error': not output.get('available', False)}
        if plan['kind'] == 'resume_reconciliation':
            from .ai_modeling import reconcile_resume
            try:
                output = reconcile_resume(
                    reader._app, self, document_context, plan['arguments']['capsule_json'],
                    read_budget=plan['arguments'].get('read_budget'),
                    object_ids=plan['arguments'].get('object_ids'))
                return dict(call_id=call_id, output=output, is_error=False)
            except Exception:
                return dict(call_id=call_id, output=dict(code='resume_reconciliation_unavailable', available=False), is_error=True)
        if plan['kind'] == 'clearance_report':
            from .ai_modeling import clearance_report
            try:
                output = clearance_report(
                    reader._app, self, document_context,
                    plan['arguments']['pairs'], plan['arguments']['threshold'],
                )
            except Exception:  # SDK boundary; never publish raw/private exception data
                output = {'available': False, 'complete': False, 'incomplete': False,
                          'code': 'exact_measurement_unavailable', 'geometry_changed': False}
            return {'call_id': call_id, 'output': output,
                    'is_error': not output.get('available', False)}
        if plan['kind'] in ('geometry_inspection', 'geometry_measurement'):
            from .ai_modeling import inspect_object, measure_objects
            try:
                output = (inspect_object(reader._app, plan['arguments']['object_id'], include_edges=True)
                          if plan['kind'] == 'geometry_inspection' else
                          measure_objects(reader._app, plan['arguments']['left'], plan['arguments']['right']))
            except Exception:  # SDK boundary; never publish raw/private exception data
                output = {'available': False, 'code': 'exact_measurement_unavailable'}
            return {'call_id': call_id, 'output': output,
                    'is_error': not output.get('valid', output.get('available', False))}
        if plan['kind'] in ('clarified_parameter_template', 'clarified_parameter_answers'):
            doc_units = None
            if reader is not None:
                try:
                    workspace = reader.read("narwhal.workspace", {})
                    if isinstance(workspace, dict):
                        unit_val = workspace.get("unit_system") or workspace.get("units")
                        if isinstance(unit_val, str):
                            doc_units = unit_val
                except ReadError:
                    doc_units = None
            try:
                output = self._exchange({
                    "op": plan["kind"],
                    "token": token,
                    "binding": self._binding(document_context),
                    "call_id": call_id,
                    "document_units": doc_units,
                })
                return {"call_id": call_id, "output": output, "is_error": False}
            except WorkflowUnavailable as exc:
                code = exc.args[0] if exc.args else "parameter_resolution_failed"
                return {"call_id": call_id, "output": {"code": code, "resolved": False, "batch": None, "authority_carried": False}, "is_error": True}
        if plan['kind'] == 'context_pack_request':
            # Selection-only provider route: gather trusted SDK reads for the
            # requested IDs here and deliver the Rust builder's exact bounded
            # pack. Provider-supplied facts never reach assembly.
            from .ai_modeling import ContextPackRefused, build_context_pack_with_workflow
            app = getattr(reader, '_app', None)
            try:
                pack = build_context_pack_with_workflow(self, reader, app, plan['arguments'])
            except ContextPackRefused as exc:
                return {'call_id': call_id, 'output': {'code': exc.code, 'available': False},
                        'is_error': True}
            except ReadError as exc:
                code = exc.args[0] if exc.args else 'read_failed'
                return {'call_id': call_id,
                        'output': {'code': code if code in SAFE_ERRORS else 'read_failed'},
                        'is_error': True}
            except Exception:
                return {'call_id': call_id, 'output': {'code': 'context_pack_unavailable', 'available': False},
                        'is_error': True}
            encoded = json.dumps(pack, ensure_ascii=True, allow_nan=False,
                                 separators=(",", ":")).encode('ascii')
            if len(encoded) != pack.get('consumed_bytes') or len(encoded) > pack.get('budget_bytes', 0):
                return {'call_id': call_id, 'output': {'code': 'context_pack_unavailable', 'available': False},
                        'is_error': True}
            return {'call_id': call_id, 'output': pack, 'is_error': False}
        if plan['kind'] in ('modeling_batch', 'negative_space_design'):
            raise WorkflowUnavailable('modeling_requires_review')
        if plan["kind"] == "proposal_only":
            raise WorkflowUnavailable("proposal_requires_review")
        if plan['kind'] == 'box_proposal':
            raise WorkflowUnavailable('box_requires_review')
        try:
            if plan["kind"] == "result":
                output = plan["output"]
            else:
                output = reader.read(plan["tool"], plan["arguments"])
            return {"call_id": call_id, "output": output, "is_error": plan.get('is_error', False)}
        except ReadError as exc:
            code = exc.args[0] if exc.args else "read_failed"
            return {"call_id": call_id, "output": {"code": code if code in SAFE_ERRORS else "read_failed"}, "is_error": True}

    def propose_box(self, token, call_id, document_context, context):
        self._main_thread()
        return self._exchange({'op': 'propose_box', 'token': token,
            'binding': self._binding(document_context), 'call_id': call_id, 'context': context})

    def decide_box(self, proposal, document_context, current, *, accepted=False):
        self._main_thread()
        return self._exchange({'op': 'decide_box', 'binding': self._binding(document_context),
            'proposal': proposal, 'current': current, 'accepted': accepted})

    def propose_circle(self, token, call_id, document_context, *, expected=None):
        self._main_thread()
        return self._exchange({"op": "propose_circle", "token": token, "binding": self._binding(document_context),
                               "call_id": call_id, "expected": expected})

    def review_proposal(self, proposal, document_context, *, current=None, accepted=False):
        """Main's explicit review decision only; never driven by provider content."""
        self._main_thread()
        return self._exchange({"op": "review_proposal", "binding": self._binding(document_context),
                               "proposal": proposal, "current": current, "accepted": accepted})

    def check_proposal(self, proposal_id, document_context, *, current=None):
        """Validate review/preconditions but ALWAYS refuse production dispatch."""
        self._main_thread()
        return self._exchange({"op": "check_proposal", "binding": self._binding(document_context),
                               "id": proposal_id, "current": current})

    def invalidate(self, reason="cancelled"):
        self._main_thread()
        self._cancel_event.set()
        if reason == "document_replaced":
            self._allow_reads = False
        try:
            result = self._exchange({"op": "cancel"} if reason == "cancelled" else
                                    {"op": "reset", "binding": self._binding()})
        except (WorkflowUnavailable, ValueError):
            self._disabled = True
            result = {"status": "cancelled"}
        result["physical_http_cancelled"] = bool(result.get("physical_http_cancelled", False))
        self._state.status = "configured" if self._state.provider.model else "disconnected"
        return result

    def close(self):
        self._main_thread()
        self._cancel_event.set()
        if self._handle:
            try:
                self._state.extra['last_diagnostics'] = self.diagnostics()
            except WorkflowUnavailable:
                pass
            try:
                self._exchange({"op": "close"})
            finally:
                self._handle = 0
                if self._state.extra.get("workflow") is self:
                    self._state.extra.pop("workflow")

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        self.close()
