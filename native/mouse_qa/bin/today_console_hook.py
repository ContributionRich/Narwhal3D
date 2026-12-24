# QA-only glue for the parity harness; never shipped or imported by the app.
# Why Python: today's Blender-hosted app keeps its console transcript inside the Blender
# process (narwhal3d.command_transcript.Transcript); no Rust or external interface can read
# it without editing the app. This echoes each line to stdout as "[console] ..." so it lands
# in the harness's per-step log, matching the native host's NARWHAL_QA_CONSOLE_LOG echo.
from narwhal3d import command_transcript as _ct

_append = _ct.Transcript.append
_append_many = _ct.Transcript.append_many


def _echo(line):
    print(f"[console] {line}", flush=True)


def append(self, line):
    result = _append(self, line)
    _echo(line)
    return result


def append_many(self, lines):
    lines = list(lines)
    result = _append_many(self, lines)
    for line in lines:
        _echo(line)
    return result


_ct.Transcript.append = append
_ct.Transcript.append_many = append_many
print("[console-hook] installed", flush=True)
