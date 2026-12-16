#!/usr/bin/env python3
"""Behavior tests for the Rust converter process supervisor and Python fallback."""
from __future__ import annotations

import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import time
from typing import cast
import types

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg
from narwhal3d import converter_process  # noqa: E402

checks = 0


def check(condition, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if condition else 'FAIL'} {label}")
    if not condition:
        raise AssertionError(label)


def script(path: Path, body: str) -> Path:
    path.write_text("#!/bin/sh\nset -eu\n" + body, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)
    return path


crate = ROOT / "native" / "converter_supervisor"
built = subprocess.run(
    ["cargo", "+1.95.0", "build", "--release", "--locked", "--offline"],
    cwd=crate, text=True, capture_output=True,
)
supervisor = crate / "target" / "release" / "narwhal-converter-supervisor"
check(built.returncode == 0 and supervisor.is_file() and os.access(supervisor, os.X_OK),
      "optimized Rust supervisor builds from tracked source for direct acceptance")
supervisor_source = (crate / "src" / "main.rs").read_text(encoding="utf-8")
check("JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_JOB_MEMORY" in supervisor_source
      and "information.JobMemoryLimit = process_memory_limit" in supervisor_source,
      "Windows containment caps both each process and the aggregate Job Object")
prior = os.environ.get("NARWHAL_CONVERTER_SUPERVISOR")
os.environ["NARWHAL_CONVERTER_SUPERVISOR"] = str(supervisor)
try:
    with tempfile.TemporaryDirectory(prefix="narwhal_converter_test_") as temporary:
        work = Path(temporary)
        success = script(work / "success.sh", "printf 'hello'; printf 'warning: note\\n' >&2\n")
        result = converter_process.run([str(success)], timeout=2)
        check(result.returncode == 0 and result.stdout == "hello"
              and "warning: note" in result.stderr,
              "native supervisor returns converter status and both streams")

        memory_bytes = 128 * 1024 * 1024
        memory_probe = work / "memory_probe.py"
        memory_probe.write_text(
            "import resource\n"
            "import sys\n"
            "expected = int(sys.argv[1])\n"
            "soft, _ = resource.getrlimit(resource.RLIMIT_AS)\n"
            "print(soft)\n"
            "if soft != expected:\n"
            "    raise SystemExit(9)\n"
            "try:\n"
            "    bytearray(expected)\n"
            "except MemoryError:\n"
            "    print('limited')\n"
            "else:\n"
            "    print('allocation unexpectedly succeeded')\n"
            "    raise SystemExit(10)\n",
            encoding="utf-8",
        )
        result = converter_process.run(
            [sys.executable, str(memory_probe), str(memory_bytes)],
            timeout=2, memory_mib=128,
        )
        check(result.returncode == 0
              and result.stdout.splitlines() == [str(memory_bytes), "limited"],
              "native forwarding applies RLIMIT_AS before converter execution")

        invalid_memory = subprocess.run(
            [str(supervisor), "--timeout-ms", "1000", "--memory-mib", "0",
             "--", str(success)],
            text=True, capture_output=True,
        )
        check(invalid_memory.returncode == 2
              and "--memory-mib must be from 1 through" in invalid_memory.stderr,
              "native supervisor rejects a zero memory limit")

        invalid_memory_effect = work / "invalid-memory-ran"
        invalid_memory_converter = script(
            work / "invalid-memory.sh", f"touch '{invalid_memory_effect}'\n",
        )
        invalid_results = [
            converter_process.run(
                [str(invalid_memory_converter)], timeout=2, memory_mib=value,
            )
            for value in (
                0, -1, 1024 * 1024 + 1, True, cast(int, cast(object, "128")),
            )
        ]
        check(all(result.returncode == -1 and result.error
                  for result in invalid_results)
              and not invalid_memory_effect.exists(),
              "Python API rejects non-positive, oversized, and non-integer limits before launch")

        noisy = script(
            work / "noisy.sh",
            "i=0; while [ $i -lt 300 ]; do printf x; i=$((i + 1)); done; printf 'THE-END'\n",
        )
        result = converter_process.run([str(noisy)], timeout=2, max_output=32)
        check(len(result.stdout.encode()) <= 32
              and result.stdout.endswith("THE-END"),
              "native capture keeps only the bounded output tail")

        environment = script(
            work / "environment.sh",
            "printf '%s|%s' \"${NARWHAL_TEST_ALLOWED:-}\" \"${NARWHAL_TEST_SECRET:-missing}\"\n",
        )
        os.environ["NARWHAL_TEST_SECRET"] = "must-not-leak"
        result = converter_process.run(
            [str(environment)], timeout=2,
            extra_env={"NARWHAL_TEST_ALLOWED": "yes"},
        )
        check(result.stdout == "yes|missing",
              "converter receives explicit additions but not unrelated application secrets")
        os.environ.pop("NARWHAL_TEST_SECRET", None)

        saved_identity = {name: os.environ.get(name) for name in ("PROCESSOR_ARCHITECTURE", "SYSTEMROOT")}
        os.environ.update(PROCESSOR_ARCHITECTURE="AMD64", SYSTEMROOT=r"C:\Windows",
                          NARWHAL_TEST_SECRET="must-not-leak")
        try:
            child = converter_process._environment(None)
        finally:
            os.environ.pop("NARWHAL_TEST_SECRET", None)
            for name, value in saved_identity.items():
                if value is None:
                    os.environ.pop(name, None)
                else:
                    os.environ[name] = value
        check(child.get("PROCESSOR_ARCHITECTURE") == "AMD64" and child.get("SYSTEMROOT") == r"C:\Windows"
              and "NARWHAL_TEST_SECRET" not in child,
              "Windows system identity reaches child workers so platform.machine() is not empty")

        failure = script(work / "failure.sh", "printf 'specific failure' >&2; exit 7\n")
        result = converter_process.run([str(failure)], timeout=2)
        check(result.returncode == 7 and result.stderr == "specific failure",
              "nonzero converter exits retain actionable diagnostics")
        # MEASURED: a validator killed by SIGSEGV came back as status 1 with no reason at
        # all, so Save said only "exact-master validation worker failed: ".
        crashing = script(work / "crash.sh", "kill -SEGV $$\n")
        result = converter_process.run([str(crashing)], timeout=2)
        check(result.returncode == -11
              and "signal 11 (SIGSEGV)" in (result.error or ""),
              "a converter killed by a signal is reported with that signal, never silently")

        invalid = script(work / "invalid.sh", "printf '\\377ok'\n")
        result = converter_process.run([str(invalid)], timeout=2)
        check(result.returncode == 0 and result.stdout.endswith("ok")
              and "\ufffd" in result.stdout and len(result.stdout.encode()) <= 8192,
              "invalid converter bytes are decoded with replacement inside the byte limit")

        pidfile = work / "grandchild.pid"
        hanging = script(
            work / "hanging.sh",
            f"sleep 30 &\nprintf '%s %s' $$ $! > '{pidfile}'\nwait\n",
        )
        result = converter_process.run([str(hanging)], timeout=0.2)
        check(result.timed_out,
              "native supervisor reports its own timeout")
        check("timed out" in (result.error or ""),
              "a native timeout carries a reason, not an empty error")
        process_ids = [int(value) for value in pidfile.read_text().split()]
        gone = set()
        for _ in range(40):
            for process_id in process_ids:
                try:
                    os.kill(process_id, 0)
                except ProcessLookupError:
                    gone.add(process_id)
            if len(gone) == len(process_ids):
                break
            time.sleep(0.05)
        check(len(gone) == len(process_ids),
              "timeout reaps both converter and spawned grandchild")

        missing_effect = work / "ran-unsupervised"
        unsupervised = script(work / "unsupervised.sh", f"touch '{missing_effect}'\n")
        os.environ["NARWHAL_CONVERTER_SUPERVISOR"] = str(work / "missing")
        for memory_mib in (None, 128):
            result = converter_process.run([str(unsupervised)], timeout=2, memory_mib=memory_mib)
            check(result.returncode == -1 and "supervisor is not installed" in (result.error or "")
                  and not missing_effect.exists(),
                  f"without the supervisor nothing runs and the refusal names it ({memory_mib})")

        side_effect = work / "runs"
        converter = script(work / "side-effect.sh", f"printf x >> '{side_effect}'\n")
        for reply in ("not json", "[]", '{"returncode": 0}', '{"returncode": 0, "stdout": "", "stderr": "", "extra": 1}'):
            malformed = script(work / "malformed-supervisor.sh", f"printf '%s' '{reply}'\n")
            os.environ["NARWHAL_CONVERTER_SUPERVISOR"] = str(malformed)
            result = converter_process.run([str(converter)], timeout=2)
            check(result.returncode == -1 and ("invalid JSON" if reply == "not json" else "malformed report")
                  in (result.error or "")
                  and not side_effect.exists(),
                  f"a malformed native reply never runs the converter itself ({reply})")
        os.environ["NARWHAL_CONVERTER_SUPERVISOR"] = str(supervisor)
        for limit in (0, 1024 * 1024 + 1):
            result = converter_process.run([str(converter)], timeout=2, max_output=limit)
            check("--max-output must be from 1" in (result.error or "") and not side_effect.exists(),
                  f"an out-of-range output limit is refused before launch ({limit})")

        empty = converter_process.run([], timeout=2)
        check(empty.error == "converter command is empty" and empty.returncode == -1,
              "empty converter commands are refused by name")
finally:
    os.environ.pop("NARWHAL_TEST_SECRET", None)
    if prior is None:
        os.environ.pop("NARWHAL_CONVERTER_SUPERVISOR", None)
    else:
        os.environ["NARWHAL_CONVERTER_SUPERVISOR"] = prior

print(f"\n{checks}/{checks} converter supervisor checks passed")
