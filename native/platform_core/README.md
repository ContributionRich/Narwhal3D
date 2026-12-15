# Narwhal platform core

`narwhal-platform-core` is a Rust 2021 `cdylib`/`staticlib` for native desktop
dialogs. It does not launch Explorer, a shell, or a helper process.

**Dependencies:** on Windows it has none. On Linux it depends on `ashpd`
(=0.11.1, MIT) and `pollster` (=0.4.0, Apache-2.0/MIT), which pull in `zbus` and
its async runtime crates, and on `fontdb` (=0.24.0, MIT, with `ttf-parser`) for
`narwhal_platform_font_path_v1`, the font-file lookup that replaces `fc-match` — all statically linked, all permissive licenses,
listed with their license-file hashes in `licenses/Native-Rust-Dependencies.txt`.
`rfd` was deliberately not used: its portal backend falls back to running the
host `zenity` program.

On Linux the file pickers are the XDG desktop portal's `FileChooser` over the
session D-Bus, so the desktop (KDE, GNOME, ...) shows its own dialog. When no
session bus or portal answers, the export returns `NARWHAL_PLATFORM_UNAVAILABLE`
so the application can offer its typed-path fallback. The portal has no
Yes/No/Cancel question, so the message-box export stays unavailable on Linux.

On Windows it imports the Unicode Win32 APIs directly:

- `GetOpenFileNameW` and `GetSaveFileNameW` from `comdlg32` for real
  Explorer-style file pickers;
- `MessageBoxW` and `IsWindow` from `user32` for Yes/No/Cancel questions and
  optional owner validation.

The same exports are present on other platforms and return
`NARWHAL_PLATFORM_UNAVAILABLE` after validating the versioned request. No Rust
pointer or allocation crosses the public ABI: all input strings are bounded
caller-owned UTF-8 slices and all output bytes are caller-owned.

## ABI summary

Include `include/narwhal_platform_core.h`. Every request record has
`struct_size` and `abi_version`; initialize both to `sizeof(record)` and
`NARWHAL_PLATFORM_CORE_ABI_VERSION`. Reserved fields must be zero.

File filters are an array of description/glob pairs. A glob may contain multiple
patterns separated by semicolons, for example `*.3dm;*.3dmbak`. Rust converts
pairs to Win32's exact
`description\0glob\0description\0glob\0\0` UTF-16 representation. UTF-8 is
strict: malformed input and embedded NULs are errors rather than lossy
conversion.

A file-dialog result distinguishes `OK`, `CANCEL`, `UNAVAILABLE`, and `ERROR`.
On `OK`, `required_capacity` includes the UTF-8 trailing NUL. Callers may either:

1. provide a fixed output buffer (the maximum accepted capacity is 512 KiB); or
2. pass `NULL, 0`, receive a nonzero `retry_token`, allocate the reported size,
   and call `narwhal_platform_dialog_result_copy_v1`.

The second call only copies the already selected path; it never opens the dialog
again. A successful copy consumes the token. A size query or undersized copy
retains it. Call `narwhal_platform_dialog_result_discard_v1` if abandoning it.
The bounded store holds at most 32 pending results.

`owner_window` defaults to zero. A nonzero Windows value must be a live HWND
accepted by `IsWindow`. Paths are returned exactly as Unicode text from the
picker and are never shell-split, unquoted, opened, or otherwise interpreted.

## Build and test

Run from `native/platform_core`:

```text
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

The Linux release products are under `target/release/` (including
`libnarwhal_platform_core.so` and `libnarwhal_platform_core.a`). Linux tests also
prove that both dialog exports return `UNAVAILABLE` without displaying UI.

If the GNU Windows target is installed:

```text
rustup target list --installed
cargo build --release --target x86_64-pc-windows-gnu
objdump -p target/x86_64-pc-windows-gnu/release/narwhal_platform_core.dll
```

The PE import table must include `comdlg32.dll` and `user32.dll`, with
`GetOpenFileNameW`, `GetSaveFileNameW`, `CommDlgExtendedError`, `MessageBoxW`,
`IsWindow`, and no shell-launch API. The Windows code is exercised
noninteractively through pure tests for UTF conversion, filter layout, status
constants, bounds, and fixed/two-pass output behavior; automated tests never
open a modal window.

## Windows filter and Save initialization

Glob alternatives accept ASCII whitespace (including vertical tab) and semicolons.
Rust discards empty alternatives and joins the remaining patterns with semicolons;
order, duplicates, case, Unicode and descriptions are preserved. Separator-only
globs are invalid. Original UTF-8 byte limits, embedded-NUL rejection and the final
UTF-16 block limit still apply before dispatch.

For Save, `start_path` may be a directory or a proposed full filename. Existing
Windows directories (including dotted names) and lexical directory roots/trailing
separators remain `lpstrInitialDir`; other proposals are split using Windows drive,
UNC and slash semantics. The parent becomes `lpstrInitialDir` and the proposed
basename initializes the bounded, NUL-terminated `lpstrFile` buffer. Open keeps its
directory-start behavior. No Unix-host filesystem inference is used in path tests.

Save now supplies `lpstrDefExt` only when the initially selected first filter is
a single concrete `*.ext` pattern. The bounded, NUL-terminated UTF-16 extension
allocation remains alive through the blocking call. Open, missing filters, wildcard
patterns, multiple alternatives, paths, and invalid extensions receive no default;
no later filter is substituted. Unicode and case are preserved.

This closes an overwrite-confirmation gap: the application appends `.narwhal` to
extensionless results, and its atomic publisher replaces existing destinations
without another prompt. With a null native default, the dialog could approve
`existing` while the application subsequently replaced `existing.narwhal`.
Completion must therefore happen inside the dialog, before its overwrite check.
Explorer-style Win32 dialogs document switching the default when a concrete file
type is selected, provided `lpstrDefExt` is supplied. No hook or post-dialog
extension rewriting is added; explicit typed extensions remain authoritative.
Save retains overwrite confirmation and requires an existing parent, not an
existing proposed file. Cancel versus native error mapping is unchanged.

See Microsoft’s [Filters documentation](https://learn.microsoft.com/en-us/windows/win32/dlgbox/open-and-save-as-dialog-boxes#filters).
Native Windows qualification must still prove full `.narwhal` completion (not a
legacy three-character truncation), switching to `.3dm`, explicit extensions, and
overwrite prompts for the completed destination. Earlier GUI receipts do not
qualify this new default-extension behavior.

Rust tests compare independent exact UTF-16 blocks for the actual Picture, Open,
Import and Save filter inputs and exercise Save buffer seeding on every host.
Windows GNU compilation does not qualify an actual dialog: native Windows checks
must still verify visible image/PDF/native/interchange files, proposed Save names,
new-file acceptance, overwrite confirmation, Unicode and Cancel/error behavior.

## Interactive native Windows qualification executable

`examples/qualify_windows_dialogs.rs` opens the **real public platform C ABI**
file dialog. It is dependency-free Rust and never copies the dialog
implementation. The crate exposes only staticlib/cdylib, not an rlib, so the
example mirrors the public header's ABI records. On `x86_64-pc-windows-gnu`, it
statically links the production `narwhal_platform_core` archive using an
explicit native archive search path, with native Win32 libraries following the
archive in link order, so no platform DLL is needed alongside the executable. On
native Windows MSVC (`x86_64-pc-windows-msvc`), it imports the production
`narwhal_platform_core.dll` directly via `raw-dylib` so `link.exe` does not
encounter duplicate Rust `std`/`core` symbols from the staticlib. No Cargo
manifest changes or third-party dependencies are required.

Build from `native/platform_core` on the Linux cross-build host:

```text
cargo build --lib --target x86_64-pc-windows-gnu
cargo rustc --example qualify_windows_dialogs --target x86_64-pc-windows-gnu -- -L native=target/x86_64-pc-windows-gnu/debug
```

Or build natively on Windows MSVC from `native/platform_core`:

```text
cargo build --lib
cargo build --example qualify_windows_dialogs
```

For the native MSVC build, keep `target/debug/narwhal_platform_core.dll` next to
`target/debug/examples/qualify_windows_dialogs.exe` or on `PATH` (handled
automatically by `cargo run --example qualify_windows_dialogs`).

Transport the resulting
`target/x86_64-pc-windows-gnu/debug/examples/qualify_windows_dialogs.exe` (or
the native MSVC executable and `narwhal_platform_core.dll`) to the Windows VM.
Run in its interactive desktop session, for example:

```text
qualify_windows_dialogs.exe --kind picture --directory C:\dialog-fixtures --receipt C:\dialog-receipts\picture-png.json
qualify_windows_dialogs.exe --kind open --directory C:\dialog-fixtures --receipt C:\dialog-receipts\open-unicode.json
qualify_windows_dialogs.exe --kind save --directory C:\dialog-fixtures --receipt C:\dialog-receipts\save-proposal.json
```

`--kind` is exactly `picture`, `open`, or `save`; both paths must be absolute
Windows paths, the fixture directory and receipt parent must already exist, and
all arguments must be Unicode and at most 16 KiB each. Use a **fresh receipt
basename for every run**, including cancellation cases. Existing receipt and
ready-marker files are never overwritten. Only these two new receipt files are
written; the executable does not create fixtures, open selected file contents,
or write a document selected in Save.

Before invoking the blocking dialog, it writes and syncs
`<receipt>.ready.json` (for example `picture-png.json.ready.json`), bounded to
256 KiB. The marker contains `phase: "ready-to-invoke"`, `pid`, `kind`, unique
`title` (case plus PID), `directory`, and `start_path`. It also prints and flushes
that JSON to stdout. The marker means the ABI call is about to happen, **not**
that a native window has already appeared; UIAutomation must wait for the exact
title/PID. Readers should retry while a just-created marker is incomplete.

After the real dialog returns, the separate result receipt (bounded to 4 MiB)
contains the same metadata plus `phase: "result"`, `return_status`, numeric
`status`, `status_name`, `path` (or null), `selected_filter_index` (Win32 one-based),
`required_capacity` (including NUL), `written_length`, `error_code`, `system_error`,
and `retry_token`. Status names are `OK`, `CANCEL`, `UNAVAILABLE`, and `ERROR`.
Both successful selection and user cancellation exit 0 after writing the receipt;
setup/ABI/native failures exit 2 with stderr diagnostics. A native error still
gets a result receipt. The 512 KiB caller output buffer covers the ABI maximum;
an unexpected retained-result token is discarded, recorded, and treated as a
qualification failure, not silently accepted.

The raw Picture input is exactly `*.png *.jpg *.jpeg *.pdf *.PDF`. Open supplies
a space-joined supported-files list plus separate `.narwhal` and `.3dm` filters.
Save supplies native `.narwhal` first, `.3dm` second, and starts with the full
`<directory>\Untitled.narwhal` proposal. Main's external/private UIAutomation
must inspect visible candidates, choose the actual file, and click Open/Save
(or Cancel). The example has **no automation, selection injection, timeout,
auto-dismiss, or bypass**. Repeat Picture for PNG/JPG/JPEG/PDF, Open for Unicode
`.narwhal` and `.3dm`, Save for the proposed basename/new destination, and at least
one Cancel run. A Save acceptance proves dialog behavior only; it writes no model.

Linux validation, with no dialog or owner application involved:

```text
cargo test --example qualify_windows_dialogs
cargo run --example qualify_windows_dialogs
```

The second command explicitly prints `UNAVAILABLE` and exits 2 on non-Windows,
without creating receipts. Example unit tests cover CLI rejection/bounds, raw
filter inputs, JSON Unicode/control escaping, bounded create-new receipt behavior,
and this unsupported-platform path. Windows compilation is not an actual Win32
GUI qualification receipt; transport and native interaction remain external.

## Native Windows qualification for the usability fixes

The current Rust example was exercised in an owned Windows 11 VM. Seven dialog
cases passed: visible PNG/JPG/JPEG alternatives and selection, visible native
`.narwhal`/`.3dm` files and selection, a seeded Save As name and a new destination,
and cancellation. Four additional Save cases passed: full `.narwhal` completion
from an extensionless name, explicit `.3dm` and uppercase `.NARWHAL` preservation,
and an extensionless existing name producing a prompt for `existing.narwhal`;
declining the prompt left the dialog open, then Cancel returned no path. All
cases used an owned Unicode/emoji folder. Project-list fixtures test the file
dialog, not project decoding.

The exported Win32 ABI was statically linked into the qualification example.
This does not certify a newly assembled release, physical-GPU behavior, every
format, or file-type-dropdown switching; the latter was not established by the
remote automation. No historical release assets were replaced.
