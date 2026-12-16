"""Run optional converter tools through the bounded Rust process supervisor.

The supervisor (native/converter_supervisor) owns process-group/job teardown, the memory
ceiling, output draining and its limits. Without it nothing runs: the refusal names it.
"""
from __future__ import annotations

from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
from collections.abc import Mapping, Sequence

_ALLOWED_ENV = (
    "PATH", "HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP", "LANG", "LC_ALL",
    "LC_CTYPE", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "FONTCONFIG_PATH", "FONTCONFIG_FILE",
    "LD_LIBRARY_PATH",
    # Windows system identity, not secrets: without PROCESSOR_ARCHITECTURE a child's
    # platform.machine() is empty (MEASURED: the document worker then refused the
    # qualified observer), and CPython needs SYSTEMROOT for its OS services.
    "SYSTEMROOT", "WINDIR", "PROCESSOR_ARCHITECTURE", "PROCESSOR_ARCHITEW6432", "PATHEXT", "COMSPEC",
)


@dataclass(frozen=True)
class Result:
    returncode: int
    stdout: str
    stderr: str
    timed_out: bool = False
    error: str | None = None


def _environment(extra: Mapping[str, str] | None) -> dict[str, str]:
    env = {name: os.environ[name] for name in _ALLOWED_ENV if name in os.environ}
    if extra:
        env.update({str(key): str(value) for key, value in extra.items()})
    return env


def _supervisor() -> str | None:
    explicit = os.environ.get("NARWHAL_CONVERTER_SUPERVISOR")
    if explicit:
        return explicit if os.path.isfile(explicit) and os.access(explicit, os.X_OK) else None
    try:
        from .runtime_tools import arch_name, platform_name

        key = f"{platform_name()}-{arch_name()}"
    except Exception:  # noqa: BLE001
        return None
    root = Path(__file__).resolve().parents[1]
    candidates = (
        root / "runtime" / key / "bin" / ("narwhal-converter-supervisor.exe"
                                           if key.startswith("windows-")
                                           else "narwhal-converter-supervisor"),
        root / "artifacts" / "converter-supervisor" / key /
            ("narwhal-converter-supervisor.exe" if key.startswith("windows-")
             else "narwhal-converter-supervisor"),
    )
    return next((str(path) for path in candidates
                 if path.is_file() and os.access(path, os.X_OK)), None)


def run(
    argv: Sequence[str],
    *,
    timeout: float,
    extra_env: Mapping[str, str] | None = None,
    max_output: int = 8192,
    memory_mib: int | None = None,
) -> Result:
    """Run one converter with bounded output and an optional process memory ceiling."""
    if not argv:
        return Result(-1, "", "", error="converter command is empty")
    if memory_mib is not None and type(memory_mib) is not int:
        return Result(-1, "", "", error="memory_mib must be an integer")
    supervisor = _supervisor()
    if supervisor is None:
        return Result(-1, "", "", error="the native converter supervisor is not installed; "
                                        "nothing was run")
    command = [supervisor, "--timeout-ms", str(max(1, round(timeout * 1000))),
               "--max-output", str(max_output)]
    if memory_mib is not None:
        command.extend(("--memory-mib", str(memory_mib)))
    for key, value in sorted(_environment(extra_env).items()):
        command.extend(("--env", f"{key}={value}"))
    try:
        done = subprocess.run(
            [*command, "--", *map(str, argv)], check=False, capture_output=True, text=True,
            errors="replace", timeout=timeout + 10)
        if done.returncode != 0:
            return Result(-1, "", done.stderr, error=(
                f"native supervisor failed with status {done.returncode}: {done.stderr.strip()}"))
        return Result(**json.loads(done.stdout))
    except subprocess.TimeoutExpired:
        return Result(-1, "", "", timed_out=True, error="native converter supervisor timed out")
    except OSError as exc:
        return Result(-1, "", "", error=f"native supervisor could not start: {exc}")
    except json.JSONDecodeError as exc:
        return Result(-1, "", "", error=f"native supervisor returned invalid JSON: {exc}")
    except TypeError as exc:
        return Result(-1, "", "", error=f"native supervisor returned a malformed report: {exc}")
