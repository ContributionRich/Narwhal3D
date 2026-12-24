# Native file entry

The positional CLI path is read with `args_os`: spaces, Unicode, and native
non-UTF Unix paths are not reparsed as command text. Opening a missing/bad
startup file reports its error in the command transcript and keeps a clean empty
document rather than aborting before the window can appear.

`App::file_event` handles the real winit `DroppedFile` event. Drops and the
running-instance mailbox both dispatch `App::request_file(PathBuf)`:

- `.3dm` / `.narwhal`: existing unsaved-work guard and authoritative document open.
- `.step` / `.stp`: existing exact OCCT importer, one document Undo record.
- `.stl` / `.obj`: existing explicit mesh importers (not a solid faceting fallback).
- Anything else: named unsupported-type refusal, current document retained.

A pending save question is not overwritten by a new external request. Cancel
retains the original document and history. Mailbox requests wait while a command
or save question is active. A direct drop in that state is refused by name.

## Single instance

Normal window launches elect one per-user receiver with `std::fs::File::try_lock`
(Linux and Windows). The persistent lock file is never unlinked. The private
application-data `native-instance` directory contains atomically published native
path requests and acknowledgements. The Windows payload is UTF-16LE; Unix uses
native path bytes. The receiver polls one request per loop turn, with a 50 ms idle
wake-up. There is no socket listener or detached background worker.

The secondary makes its path absolute in its own working directory, publishes
it, and exits zero only after the primary dispatches it. Acknowledgement means
accepted by the host, including a save question or a named open/import error;
it does not override a user's later Cancel. An unresponsive primary is a named
error, never permission to start another primary. Session ids prevent abandoned
requests replaying after a primary restart. The persistent lock is released by
the OS when its process exits. Headless render and fixture-generation modes
remain isolated and do not join the desktop instance.

`NARWHAL_HOST_INSTANCE_DIR` selects a private directory for isolated sessions and
process tests. It must not name a public, shared temporary directory.

## Qualification

Linux exact build: CLI parser + real openNURBS file/missing-file tests; actual
winit drop dispatch for `.3dm` and exact STEP; unsupported refusal; dirty-document
Cancel/target preservation; actual second host executable forwards a relative
Unicode path and exits zero with display environment removed. No GPU/window is
created by these witnesses. STEP import asserts three analytic cylinder faces,
airtightness, closed-form volume, and one Undo.

The dependency-free platform tests run as real Linux processes and as Windows
executables under Wine, including lock exclusion/release, second-process exit,
native paths with spaces/Unicode, timeout refusal and stale-session isolation.
Production-source mutations observed RED and then restored GREEN: ignored CLI
path, discarded drop, STEP sent to Open, omitted forwarded path, bypassed unsaved
guard, lossy Unix/Windows path encoding, and bypassed session isolation.

Windows reader/host tests also cross-build without the optional exact feature.
A duplicate explicit `static:-bundle=stdc++` directive in the shared openNURBS
helper originally blocked that build. It is now emitted once per build-script
process; the real helper's duplicate-output regression went RED under a
production mutation and passed after restoration.

Windows under Wine: two CLI tests (including a real Unicode .3dm path and missing
file), two actual-drop/Cancel host tests, four existing unsaved-guard tests and all
13 platform tests pass. No test window or application GPU is created.

Remaining qualification blocker: the actual second-host-executable witness
passes on Linux, but under no-display Wine its child did not forward within the
unchanged eight-second deadline. The assertion remains enabled. Temporary
startup diagnostics did not print the child's first main-entry message before
termination; the cause is not established, and this is NOT counted as a killed
production mutation or a successful Windows end-to-end test. Standalone fixture
generation and the host test executables do run under the same Wine prefix. No
window, display server, timing relaxation, test deletion or fake acknowledgement
was used to turn that failure green. Real Windows or a qualified no-display
execution environment is still needed for full executable file-passing acceptance.
Windows exact STEP integration, desktop focus/drag event delivery and the full
application gate remain unqualified.
