# Windows native hooks R0 checkpoint

Source base: `1fecdc3a`; branch: `gpt-hooks-r0`.

Implemented:
- Explicit MSVC exports for all eleven host service entry points, including
  clipboard get/set, timer schedule/cancel and redraw request.
- Launcher sets the absolute packaged `NARWHAL_UI_CORE_LIBRARY` path before
  creating its child, overriding inherited values, and refuses a missing DLL.
- Runtime builder refuses packaging when dumpbin cannot find any of the five
  new hook exports; hook shim and timer sources enter runtime provenance.

Already implemented in the base, preserved rather than duplicated:
- Pinned MSVC static archive build in the runtime builder, with archive path
  propagated both through make.bat's environment and incremental CMake configure.
- Windows LoadLibraryA/GetProcAddress attach in the hook shim.

Validation:
- Standalone patcher Rust tests: 17 passed, including Windows export/package
  wiring, exact payload, idempotence and preflight mutation refusal.
- Mutation: removed `LINKER:/EXPORT:narwhal_host_core_clipboard_get`; Windows
  export test failed (0 occurrences versus 1); restored, all 17 passed.
- rustfmt edition 2024 check passed.
- clippy-driver edition 2024 --test -D warnings passed, then all 17 tests passed.
  Collapsed an existing nested destination guard without changing its logic.
- git diff --check passed.
- Local compilation used the common flock and systemd resource wrapper. No GUI.

Not platform qualification:
- Authorized remote probe found no compiler tools on PATH and no Podman images.
  No remote cross-build, real PE export-table inspection, PowerShell execution,
  MSVC Blender link, Windows attach, or actual command-bar paint was performed.
- The new dumpbin packaging guard must be exercised by the Windows qualification
  run; source-level export tests do not prove final executable exports.
- Existing loader uses getenv + LoadLibraryA and a drive-colon absolute-path
  check: Unicode paths, UNC paths and drive-relative rejection are not qualified.
  The launcher supplies an absolute drive path for ordinary installations; do
  not interpret that as proving all Windows installation paths work.
- Full application gate and Windows VM execution remain integration work.

No Python source changes. No heartbeat or queue edits.
