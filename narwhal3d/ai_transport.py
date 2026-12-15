"""Bounded HTTP transport adapters for the AI Assistant.

Transport is intentionally separate from UI state. Credentials are read from the supplied
environment mapping only while constructing one request and are never returned, logged, or
stored. Tool execution is outside this module and remains subject to explicit approval.
"""
from __future__ import annotations

import json
from dataclasses import dataclass
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen, HTTPRedirectHandler, build_opener

from .ai_assistant import ProviderConfig, validate_endpoint

DEFAULT_TIMEOUT_SECONDS = 30.0
MAX_RESPONSE_BYTES = 2 * 1024 * 1024
MAX_REQUEST_BYTES = 512 * 1024
MAX_MODELS = 256


class NoRedirectHandler(HTTPRedirectHandler):
    """Provider credentials must never follow a redirect, even within one origin."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        try:
            if fp is not None:
                fp.close()
        except Exception:
            pass
        error = HTTPError(req.full_url, code, "provider redirect refused", None, None)
        error.close()
        raise error


def _provider_open(request, timeout):
    return build_opener(NoRedirectHandler()).open(request, timeout=timeout)


class TransportError(RuntimeError):
    """A user-safe provider failure that contains no request credentials."""


@dataclass(frozen=True)
class TransportResult:
    text: str
    provider_id: str


@dataclass(frozen=True)
class ModelInfo:
    """Bounded public model metadata returned by a provider; never contains credentials."""

    model_id: str
    model_type: str = ""
    state: str = ""
    max_context_length: int | None = None
    tool_use: bool = False


def _endpoint(base: str, suffix: str) -> str:
    normalized = base.rstrip("/")
    if normalized.endswith(suffix):
        return normalized
    return normalized + suffix


def _request_parts(config: ProviderConfig, request_data: dict, environ) -> tuple[str, dict, dict]:
    endpoint = validate_endpoint(config.endpoint, config.allow_insecure_remote)
    messages = request_data.get("messages")
    if not isinstance(messages, list):
        raise TransportError("assistant request has no valid messages")
    context = request_data.get("context")
    if context is not None:
        messages = list(messages) + [{
            "role": "user",
            "content": "Selected Narwhal context (structured JSON):\n" + json.dumps(
                context, ensure_ascii=False, separators=(",", ":"), sort_keys=True),
        }]
    key = str(environ.get(config.credential_env, ""))
    headers = {"Content-Type": "application/json", "Accept": "application/json"}
    if config.provider_id == "openai_responses":
        if not key:
            raise TransportError(f"set {config.credential_env} before connecting")
        headers["Authorization"] = f"Bearer {key}"
        # The body and response schema are native-owned; this is only HTTP routing.
        return _endpoint(endpoint, "/responses"), headers, {}
    if config.provider_id in ("openai", "openai_compatible"):
        if config.provider_id == "openai" and not key:
            raise TransportError(f"set {config.credential_env} before connecting")
        if key:
            headers["Authorization"] = f"Bearer {key}"
        body = {"model": config.model, "messages": messages, "stream": False}
        return _endpoint(endpoint, "/chat/completions"), headers, body
    if config.provider_id == "anthropic":
        if not key:
            raise TransportError(f"set {config.credential_env} before connecting")
        headers["x-api-key"] = key
        headers["anthropic-version"] = "2023-06-01"
        body = {"model": config.model, "max_tokens": 4096, "messages": messages}
        return _endpoint(endpoint, "/v1/messages"), headers, body
    raise TransportError("unsupported assistant provider")


def _model_headers(config: ProviderConfig, environ) -> dict[str, str]:
    key = str(environ.get(config.credential_env, ""))
    headers = {"Accept": "application/json"}
    if config.provider_id in ("openai", "openai_compatible", "openai_responses"):
        if config.provider_id in ("openai", "openai_responses") and not key:
            raise TransportError(f"set {config.credential_env} before connecting")
        if key:
            headers["Authorization"] = f"Bearer {key}"
    elif config.provider_id == "anthropic":
        if not key:
            raise TransportError(f"set {config.credential_env} before connecting")
        headers["x-api-key"] = key
        headers["anthropic-version"] = "2023-06-01"
    else:
        raise TransportError("unsupported assistant provider")
    return headers


def _decode_response(response, invalid_message: str):
    raw = response.read(MAX_RESPONSE_BYTES + 1)
    if len(raw) > MAX_RESPONSE_BYTES:
        raise TransportError("provider response exceeded the size limit")
    try:
        return json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise TransportError(invalid_message) from exc


def discover_models(config: ProviderConfig, environ, opener=_provider_open,
                    timeout: float = DEFAULT_TIMEOUT_SECONDS) -> tuple[ModelInfo, ...]:
    """Return bounded chat-capable models from the configured provider's models endpoint."""
    endpoint = validate_endpoint(config.endpoint, config.allow_insecure_remote)
    suffix = "/v1/models" if config.provider_id == "anthropic" else "/models"
    outbound = Request(_endpoint(endpoint, suffix), headers=_model_headers(config, environ),
                       method="GET")
    try:
        response = opener(outbound, timeout=max(0.1, float(timeout)))
        decoded = _decode_response(response, "provider returned invalid model JSON")
    except HTTPError as exc:
        raise TransportError(f"provider models HTTP error {exc.code}") from None
    except (URLError, OSError, TimeoutError) as exc:
        raise TransportError(f"provider connection failed: {type(exc).__name__}") from None
    data = decoded.get("data") if isinstance(decoded, dict) else None
    if not isinstance(data, list):
        raise TransportError("provider returned an invalid models response")
    models = []
    seen = set()
    for item in data:
        if not isinstance(item, dict):
            continue
        model_id = item.get("id")
        if not isinstance(model_id, str):
            continue
        model_id = model_id.strip()
        if not model_id or len(model_id) > 200 or any(ord(ch) < 32 for ch in model_id):
            continue
        model_type = item.get("type", "")
        model_type = model_type.strip().lower() if isinstance(model_type, str) else ""
        if model_type in ("embedding", "embeddings") or model_id in seen:
            continue
        state = item.get("state", "")
        state = state.strip().lower() if isinstance(state, str) else ""
        context = item.get("max_context_length")
        if isinstance(context, bool) or not isinstance(context, int) or context <= 0:
            context = None
        capabilities = item.get("capabilities", ())
        tool_use = isinstance(capabilities, list) and "tool_use" in capabilities
        models.append(ModelInfo(model_id, model_type, state, context, tool_use))
        seen.add(model_id)
        if len(models) >= MAX_MODELS:
            break
    return tuple(models)


def _response_text(provider_id: str, payload) -> str:
    try:
        if provider_id in ("openai", "openai_compatible"):
            text = payload["choices"][0]["message"]["content"]
        else:
            blocks = payload["content"]
            text = "\n".join(block["text"] for block in blocks
                             if isinstance(block, dict) and block.get("type") == "text")
    except (KeyError, IndexError, TypeError) as exc:
        raise TransportError("provider returned an invalid response shape") from exc
    if not isinstance(text, str) or not text.strip():
        raise TransportError("provider returned no assistant text")
    return text.strip()


def send_chat(config: ProviderConfig, request_data: dict, environ,
              opener=_provider_open, timeout: float = DEFAULT_TIMEOUT_SECONDS) -> TransportResult:
    """Send one non-streaming chat request with strict size and timeout bounds."""
    if config.provider_id == "openai_responses":
        raise TransportError("OpenAI Responses requires the native workflow API")
    if not config.model:
        raise TransportError("choose a model in AI Assistant Settings")
    url, headers, payload = _request_parts(config, request_data, environ)
    encoded = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    if len(encoded) > MAX_REQUEST_BYTES:
        raise TransportError("assistant request is too large")
    outbound = Request(url, data=encoded, headers=headers, method="POST")
    try:
        response = opener(outbound, timeout=max(0.1, float(timeout)))
        raw = response.read(MAX_RESPONSE_BYTES + 1)
    except HTTPError as exc:
        raise TransportError(f"provider HTTP error {exc.code}") from None
    except (URLError, OSError, TimeoutError) as exc:
        raise TransportError(f"provider connection failed: {type(exc).__name__}") from None
    if len(raw) > MAX_RESPONSE_BYTES:
        raise TransportError("provider response exceeded the size limit")
    try:
        decoded = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise TransportError("provider returned invalid JSON") from exc
    return TransportResult(_response_text(config.provider_id, decoded), config.provider_id)


# Workflow HTTP integration only; Rust owns request construction and response parsing.
from copy import deepcopy
from dataclasses import field
import threading
from time import monotonic

TURN_MAX_REQUEST_BYTES = 256 * 1024
TURN_MAX_RESPONSE_BYTES = 512 * 1024
TURN_READ_CHUNK_BYTES = 64 * 1024
TURN_MAX_READ_CALLS = 1024
_TURN_IO_SLOTS = threading.BoundedSemaphore(2)


@dataclass(frozen=True)
class PreparedTurn:
    config: ProviderConfig = field(repr=False)
    data: dict = field(repr=False)
    cancel_event: threading.Event = field(repr=False)
    native_lib: object = field(default=None, repr=False)
    native_handle: int = field(default=0, repr=False)


@dataclass(frozen=True)
class TurnTransportResult:
    token: dict = field(repr=False)
    raw: str | None = field(default=None, repr=False)
    failure: str | None = None
    http_status: int | None = None
    physical_http_cancelled: bool = False


def _turn_remaining(deadline):
    remaining = deadline - monotonic()
    if remaining <= 0:
        raise TimeoutError
    return remaining


def send_turn(prepared: PreparedTurn, environ, opener=_provider_open) -> TurnTransportResult:
    """Send one Rust-prepared JSON body; cancellation discards output, not HTTP work.

    Snapshot at entry so caller changes during I/O cannot alter correlation or payload.
    Failure strings are static codes, never exception or provider response text.
    Elapsed deadlines are checked around I/O, not enforced by a background watchdog.
    DNS/header/open, an individual read (including custom blocking openers/readers),
    and close cannot be physically interrupted here. A late return is discarded;
    physical_http_cancelled stays False and a slot stays held until cleanup ends.
    """
    token, response, acquired = {}, None, False
    if opener is _provider_open and getattr(prepared, "native_lib", None) is not None:
        native = _maybe_send_turn_native(prepared, environ)
        if native is not None:
            return native
    try:
        started = monotonic()
        data = prepared.data
        cancel_event = prepared.cancel_event
        if isinstance(data, dict) and isinstance(data.get("token"), dict):
            token = deepcopy(data["token"])
        if cancel_event.is_set():
            return TurnTransportResult(token, failure="cancelled")
        acquired = _TURN_IO_SLOTS.acquire(blocking=False)
        if not acquired:
            return TurnTransportResult(token, failure="transport_busy")
        data = deepcopy(data)
        config = deepcopy(prepared.config)
        if (not isinstance(data, dict) or not isinstance(data.get("token"), dict)
                or not isinstance(data.get("binding"), dict)
                or not isinstance(data.get("body"), dict)):
            return TurnTransportResult(token, failure="invalid_ready")
        timeout_ms = data.get("timeout_ms")
        if type(timeout_ms) is not int or not 1 <= timeout_ms <= 300000:
            return TurnTransportResult(token, failure="invalid_timeout")
        deadline = started + timeout_ms / 1000.0
        if data["body"].get("stream", False) is not False:
            return TurnTransportResult(token, failure="invalid_ready")
        try:
            encoded = json.dumps(data["body"], ensure_ascii=False, allow_nan=False,
                                 separators=(",", ":")).encode("utf-8")
        except (TypeError, ValueError, UnicodeError, RecursionError):
            return TurnTransportResult(token, failure="invalid_body")
        if len(encoded) > TURN_MAX_REQUEST_BYTES:
            return TurnTransportResult(token, failure="request_too_large")
        # HTTP routing must match the native-approved snapshot, even if a caller
        # changed a frozen dataclass's mutable __dict__ before this worker started.
        route = {"provider_id": config.provider_id, "model": config.model,
                 "endpoint": validate_endpoint(config.endpoint, config.allow_insecure_remote),
                 "credential_env": config.credential_env,
                 "allow_insecure_remote": config.allow_insecure_remote}
        bound = data["binding"].get("config")
        if not isinstance(bound, dict) or any(bound.get(key) != value for key, value in route.items()):
            return TurnTransportResult(token, failure="request_scope_changed")
        url, headers, _ = _request_parts(config, {"messages": []}, environ)
        outbound = Request(url, data=encoded, headers=headers, method="POST")
        if cancel_event.is_set():
            return TurnTransportResult(token, failure="cancelled")
        response = opener(outbound, timeout=_turn_remaining(deadline))
        _turn_remaining(deadline)
        if cancel_event.is_set():
            return TurnTransportResult(token, failure="cancelled")
        reader = getattr(response, "read1", None)
        incremental = callable(reader)
        if not incremental:
            reader = response.read
        raw = bytearray()
        for _ in range(TURN_MAX_READ_CALLS if incremental else 1):
            if cancel_event.is_set():
                return TurnTransportResult(token, failure="cancelled")
            _turn_remaining(deadline)
            amount = TURN_MAX_RESPONSE_BYTES + 1 - len(raw)
            if incremental:
                amount = min(TURN_READ_CHUNK_BYTES, amount)
            chunk = reader(amount)
            _turn_remaining(deadline)
            if cancel_event.is_set():
                return TurnTransportResult(token, failure="cancelled")
            if len(raw) + len(chunk) > TURN_MAX_RESPONSE_BYTES:
                return TurnTransportResult(token, failure="response_too_large")
            raw.extend(chunk)
            if not chunk or not incremental:
                break
        else:
            return TurnTransportResult(token, failure="response_read_limit")
        try:
            text = raw.decode("utf-8", errors="strict")
        except UnicodeDecodeError:
            return TurnTransportResult(token, failure="invalid_utf8")
        return TurnTransportResult(token, raw=text)
    except HTTPError as exc:
        response = exc
        status = exc.code if type(exc.code) is int and 100 <= exc.code <= 599 else None
        return TurnTransportResult(token, failure="http_error", http_status=status)
    except TimeoutError:
        return TurnTransportResult(token, failure="timeout")
    except Exception:
        return TurnTransportResult(token, failure="transport_failed")
    finally:
        try:
            close = getattr(response, "close", None)
            if callable(close):
                close()
        except Exception:
            pass  # Cleanup must not replace the safe result with exception text.
        finally:
            if acquired:
                _TURN_IO_SLOTS.release()


def _native_workflow_rpc(library, handle: int, payload: dict) -> dict:
    """Minimal FFI JSON exchange with the loaded automation_core library."""
    import ctypes
    library.narwhal_workflow_abi.restype = ctypes.c_uint32
    if library.narwhal_workflow_abi() != 1:
        raise TransportError("native_workflow_unavailable")
    revision = getattr(library, "narwhal_workflow_api_revision", None)
    if revision is None:
        raise TransportError("native_modeling_update_required")
    revision.restype = ctypes.c_uint32
    if revision() != 12:
        raise TransportError("native_modeling_update_required")
    call = library.narwhal_workflow_json
    call.argtypes = [ctypes.c_uint64, ctypes.c_char_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t]
    call.restype = ctypes.c_ssize_t
    raw = json.dumps(payload, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode("utf-8")
    if len(raw) > 1_048_576:
        raise ValueError("request_too_large")
    output = ctypes.create_string_buffer(524_288)
    size = call(int(handle), raw, len(raw), output, len(output))
    if not 0 < size <= len(output):
        raise TransportError("workflow_backend_failed")
    return json.loads(output.raw[:size])


def _maybe_send_turn_native(prepared: PreparedTurn, environ) -> TurnTransportResult | None:
    """Route plain http:// turns to Rust's cancellable socket worker; keep https:// on TLS opener."""
    from urllib.parse import urlsplit
    try:
        endpoint = str(prepared.config.endpoint).strip()
        if urlsplit(endpoint).scheme != "http":
            return None
    except Exception:
        return None
    return send_turn_native(prepared, environ, library=prepared.native_lib)


def send_turn_native(prepared: PreparedTurn, environ, library=None, *,
                     require_active_session: bool | None = None) -> TurnTransportResult:
    """Execute one prepared http:// turn through Rust's cancellable TCP transport."""
    token = {}
    try:
        data = prepared.data
        if isinstance(data, dict) and isinstance(data.get("token"), dict):
            token = deepcopy(data.get("token"))
        if prepared.cancel_event.is_set():
            return TurnTransportResult(token, failure="cancelled")
        data = deepcopy(data)
        config = deepcopy(prepared.config)
        if (not isinstance(data, dict) or not isinstance(data.get("token"), dict)
                or not isinstance(data.get("binding"), dict)
                or not isinstance(data.get("body"), dict)):
            return TurnTransportResult(token, failure="invalid_ready")
        timeout_ms = data.get("timeout_ms")
        if type(timeout_ms) is not int or not 1 <= timeout_ms <= 300000:
            return TurnTransportResult(token, failure="invalid_timeout")
        if data["body"].get("stream", False) is not False:
            return TurnTransportResult(token, failure="invalid_ready")
        try:
            encoded = json.dumps(data["body"], ensure_ascii=False, allow_nan=False,
                                 separators=(",", ":")).encode("utf-8")
        except (TypeError, ValueError, UnicodeError, RecursionError):
            return TurnTransportResult(token, failure="invalid_body")
        if TURN_MAX_REQUEST_BYTES < len(encoded):
            return TurnTransportResult(token, failure="request_too_large")
        route = {"provider_id": config.provider_id, "model": config.model,
                 "endpoint": validate_endpoint(config.endpoint, config.allow_insecure_remote),
                 "credential_env": config.credential_env,
                 "allow_insecure_remote": config.allow_insecure_remote}
        bound = data["binding"].get("config")
        if not isinstance(bound, dict) or any(bound.get(k) != v for k, v in route.items()):
            return TurnTransportResult(token, failure="request_scope_changed")
        _request_parts(config, {"messages": []}, environ)
        key = str(environ.get(config.credential_env, ""))
        if library is None:
            from .ai_assistant import _load_workflow_library
            library = _load_workflow_library()
        handle = int(getattr(prepared, "native_handle", 0) or 0)
        require_session = bool(handle) if require_active_session is None else bool(require_active_session)
        reply = _native_workflow_rpc(library, handle, {
            "op": "http_send_turn",
            "token": token,
            "binding": data["binding"],
            "body": data["body"],
            "timeout_ms": timeout_ms,
            "api_key": key or None,
            "require_active_session": require_session,
        })
        physical = bool(reply.get("physical_http_cancelled", False))
        failure = reply.get("failure")
        if prepared.cancel_event.is_set() and failure is None:
            return TurnTransportResult(token, failure="cancelled", physical_http_cancelled=physical)
        status = reply.get("http_status")
        http_status = status if type(status) is int and 100 <= status <= 599 else None
        raw_text = reply.get("raw") if failure is None and isinstance(reply.get("raw"), str) else None
        return TurnTransportResult(token, raw=raw_text, failure=failure,
                                   http_status=http_status, physical_http_cancelled=physical)
    except Exception:
        return TurnTransportResult(token, failure="transport_failed")  # static failure only


def cancel_native_http(library, handle: int = 0, token: dict | None = None) -> dict:
    """Physically abort any in-flight native HTTP socket for the given conversation/token."""
    payload: dict[str, object] = {"op": "http_cancel"}
    if handle:
        payload["conversation"] = int(handle)
    if token is not None:
        payload["token"] = token
    return _native_workflow_rpc(library, handle, payload)


def native_http_state(library) -> dict:
    """Return bounded native transport slot occupancy and stage state."""
    return _native_workflow_rpc(library, 0, {"op": "http_state"})
