# Windows native host: build and headless Wine qualification (#1142)

MEASURED 2026-12-20 on Linux with MinGW-w64 (UCRT) and Wine 11.21, no VM.

## Build

```sh
scripts/build_opennurbs_cross.sh x86_64-pc-windows-gnu rhino3dm-8.35.0.tar.gz WORK
# prints NARWHAL_OPENNURBS_TREE / NARWHAL_OPENNURBS_BUILD; then, in native/narwhal_host:
NARWHAL_HOST_REQUIRE_OPENNURBS=1 NARWHAL_HOSTDOC_REQUIRE_OPENNURBS=1 \
  cargo build --offline --locked --target x86_64-pc-windows-gnu --bin narwhal-host
```

The result is one self-contained `narwhal-host.exe`: libstdc++/libgcc are static and its
import table names only Windows system DLLs (kernel32, user32, gdi32, dwrite, dxgi,
opengl32, ole32, the UCRT `api-ms-win-crt-*` set, ...). No MinGW runtime DLL is shipped
or needed. Not yet covered: the `exact` feature (Windows OCCT build), MSVC, release/LTO,
an installer and its uninstall.

Two Windows-only defects were fixed on the way:

* `native/narwhal_host/cpp/opennurbs_link.rs`: host_document builds two glue archives,
  and naming `static:-bundle=stdc++` twice made rustc refuse the Windows build
  ("overriding linking modifiers"). The link libraries are now emitted once.
* `opennurbs-mingw.patch` (opennurbs_string_format.cpp): under MinGW openNURBS took the
  clang `vswprintf` path for wide formatting, which returned empty strings, so every
  `ON_wString::Format` result was lost: a saved dimension style dropped its "1 = 10"
  scale and its 0.1 scale became NaN. Windows now uses the UCRT positional formatters
  like the MSVC build (MinGW declares them only when `<wchar.h>` precedes `<stdio.h>`,
  so the patch defines them as MinGW's own `<wchar.h>` does). Test:
  `native/host_document/tests/formatted_text.rs`, run on Linux and under Wine
  (`CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine`); RED with the old patch.

## Qualification: open, edit, save, compare with Linux

```sh
scripts/qualify_windows_native_host.sh LINUX_HOST WINDOWS_EXE SAME_DOCUMENT ARIAL_DIR WORK
```

Both builds open the same fixture, draw `Circle 0,0,0 5` and `SaveAs`; the
`same_document` example of host_document compares the canonical record streams (new
objects matched with their fresh ids masked). Run it on a private display with
dbus-run-session; it uses a private WINEPREFIX. Wine has no Arial (it substitutes
"WineArial"), so the script installs the given Arial files, as on a clean Windows.

Result: every record is identical, including the new circle's geometry and attributes
and the default dimension style's font.

PANOSE-1 rule (OURS): a font's PANOSE-1 classification (10 bytes) comes only from the
document, never from the fonts installed on the machine. Stock openNURBS on Windows copies
it from the installed font through DirectWrite (Arial: `02 0b 06 04 02 02 02 02 02 04`),
while Linux has no installed-font data and keeps the document's bytes (zeros for a new
document). The same document would then save different bytes on each platform, depending on
which fonts happen to be installed. `opennurbs-mingw.patch` (opennurbs_font.cpp) stops that
copy on Windows, so both platforms write what the document holds; a PANOSE read from a file
is still preserved. Seen RED: with the copy restored the qualification reports
`table 8: record ... differs` (the dimension style); restored, `same document: 7 records`.

## Installer and uninstall (acceptance tests 1 and 3)

`native/narwhal_windows_setup` builds `narwhal3d-setup.exe`, one self-contained Rust
program with the bundle embedded (no installer toolkit, no runtime besides Windows):

```sh
NARWHAL_INSTALL_PAYLOAD=BUNDLE_DIR cargo build --offline --release \
  --manifest-path native/narwhal_windows_setup/Cargo.toml --target x86_64-pc-windows-gnu
```

It installs per user (no administrator rights) into `%LOCALAPPDATA%\Programs\Narwhal3D`
(`/D=FOLDER` to choose; `/S` silent), copies itself there as `uninstall.exe`, and adds the
Apps & Features entry under `HKCU\...\Uninstall\Narwhal3D`. The uninstaller removes exactly
the files it installed and the folders they leave empty, then the entry; a hidden `cmd.exe`
deletes `uninstall.exe` and the folder after it exits (Windows cannot delete a running
program). Files the user added stay, and keep their folder.

```sh
scripts/qualify_windows_installer.sh SETUP_EXE WORK
```

A fresh Wine prefix: silent install, the installed host opens, edits and saves a document,
silent uninstall; then every file and registry line is compared with the snapshot taken
before installing, and anything added fails. MEASURED: pass. Seen RED: without the
registry delete (the Narwhal3D key is reported), without the deferred self-removal
(`uninstall.exe` and its folder), and without removing an emptied `Programs` folder.
The standard `...\CurrentVersion\Uninstall` key, which every Windows has and a fresh Wine
prefix lacks, is created before the snapshot.

Install also adds a per-user Start-menu shortcut
(`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Narwhal3D.lnk`, written through the
Shell's `IShellLinkW`) and a per-user `.3dm` association under `HKCU\Software\Classes`:
the program id `Narwhal3D.3dm` (open command `"...\narwhal-host.exe" "%1"`), an entry in
`.3dm\OpenWithProgids`, and the `.3dm` default only when no other program has one
(OURS: another program's association is never taken over). Uninstall removes the shortcut,
the program id and our "Open with" entry, the default only if it is still ours, and the
`.3dm` key only if nothing else is left in it (`src/assoc.rs`; its unit tests restore a
foreign association exactly, RED when install takes the default over or uninstall leaves
the emptied key). The qualification checks the shortcut and the open command after
installing; seen RED without the uninstaller's desktop-integration removal (the `.lnk` and
every association key are reported). Wine's `winemenubuilder`, which mirrors Start-menu
shortcuts into the Linux desktop's menus and has no Windows counterpart, is switched off in
the script's prefix.

## Exact geometry (OCCT) on Windows

MEASURED 2026-12-20, MinGW-w64 cross build, run under Wine. OCCT 8.0.1 (the pinned
`vendor/occt-src`) is built **static** with the same toolkit list as Linux:

```sh
cmake -S vendor/occt-src -B OCCT_WIN -DCMAKE_SYSTEM_NAME=Windows \
  -DCMAKE_C_COMPILER=x86_64-w64-mingw32-gcc -DCMAKE_CXX_COMPILER=x86_64-w64-mingw32-g++ \
  -DCMAKE_RC_COMPILER=x86_64-w64-mingw32-windres -DCMAKE_BUILD_TYPE=Release \
  -DBUILD_LIBRARY_TYPE=Static -DCMAKE_CXX_FLAGS=-Wa,-mbig-obj \
  -DUSE_FREETYPE=OFF -DUSE_FREEIMAGE=OFF -DUSE_OPENGL=OFF -DUSE_GLES2=OFF -DUSE_D3D=OFF \
  -DUSE_TBB=OFF -DUSE_VTK=OFF -DUSE_TK=OFF -DUSE_TCL=OFF -DBUILD_MODULE_<each>=OFF \
  "-DBUILD_ADDITIONAL_TOOLKITS=<the list in narwhal_host_bundle/src/workflow.rs>"
cmake --build OCCT_WIN          # ~40 min at 4 jobs; archives in OCCT_WIN/win64/gcc/lib
```

Not `-mcrtdll=ucrt`: the distribution's MinGW libstdc++ is built against msvcrt
(`std::fpos<int>`), and OCCT's streams then fail to link. Then, with
`NARWHAL_OCCT_LIB_DIR=OCCT_WIN/win64/gcc/lib` and `CC/CXX/AR` set to the MinGW tools,
`cargo build --release --target x86_64-pc-windows-gnu` in `native/geometry_core` gives one
`narwhal_geometry_core.dll` (OCCT and libstdc++ inside; imports only Windows system DLLs).
`narwhal-host --features exact` links it, with `NARWHAL_OCCT_INCLUDE_DIR` = the flattened
`occt-include` that the geometry_core build leaves in its OUT_DIR; host_scene merges its
OCCT toolkits into one archive, because a library crate's link arguments never reach the
final link. Ship the DLL beside `narwhal-host.exe`.

Results before the maths fix below (now 214 pass under Wine, with the hang skipped):

* geometry_core's own tests, built for Windows and run under Wine: **213 pass, 1 fails,
  1 hangs**. The failure is a last-bits difference
  (`brep_description_shares_topology_and_spells_exact_numbers`: `-7.347638122934264e-16`
  on Windows against `-7.347880794884119e-16` on Linux, a coordinate that is zero up to
  rounding). The hang is `recipe_bevels::unpatched_occt_refuses_the_patch_series_cases`:
  on Linux unpatched OCCT refuses these fillets, while the Windows OCCT build does not
  return in 25 minutes.
* Open, draw `Sphere 0,0,0 5`, save on both platforms: every record is identical except
  the sphere's, which first differs at one double (`-3.06e-16`, again zero up to rounding).
* Cause: each platform's C maths library (msvcrt against glibc) rounds `sin`/`cos` near
  multiples of pi differently, and OCCT/openNURBS call them directly.

Fix (OURS): one maths implementation on both platforms. `narwhal_detmath::export_c_maths!()`
defines the C symbols (`sin`, `cos`, `sincos`, `tan`, `asin`, `acos`, `atan`, `atan2`, the
hyperbolics, `exp`, `log`, `log10`, `log2`, `cbrt`, `pow`, `hypot` and their `float`
forms) backed by detmath, the deterministic Rust maths the native crates already use. It is
invoked in geometry_core (its DLL / shared library and test binaries) and in
`narwhal-host`. On Windows the static OCCT and openNURBS references resolve to them at
link time (the DLL imports no transcendental from msvcrt); on Linux the binary's
definitions come first in the dynamic lookup that the shared OCCT libraries perform.
glibc's results are unchanged on Linux (geometry_core: all tests and goldens pass). Tests:
`kernel_maths_calls_resolve_to_the_deterministic_implementation` (Linux, RED when `sin` is
not exported) and, under Wine, `brep_description_shares_topology_and_spells_exact_numbers`
(now passes; RED with `sin`/`cos`/`sincos` un-exported).

A new exact solid's master key (`Narwhal3D:KernelShape`) was a fresh random id; it now names
the object's own id (`object_from_master_with_id`), which the host keeps reproducible, so the
same edit saves the same bytes on every run.

`scripts/qualify_windows_native_host.sh` now also draws `Sphere 0,0,0 5` (both hosts built
with `exact`). MEASURED 2026-12-20: `same document: 8 records`, every record identical, the
exact sphere included. Seen RED with `sin`/`cos`/`sincos` un-exported: the sphere record
differs at one near-zero double.

`recipe_bevels::unpatched_occt_refuses_the_patch_series_cases` still does not return under
Wine, with deterministic maths too, so it is not a rounding effect. MEASURED: the process uses
~0.15 s of CPU and has one thread left, libtest's main thread waiting for the result. The
test's thread is gone. With `WINEDEBUG=+seh`: OCCT raises its C++ exception (GCC code
`0x20474343`) in the fillet. While Wine's ntdll unwinds it, it faults 724 times in a nest
(access violations reading just past the thread's stack, the stack pointer falling each time)
until the thread dies without reporting. Other tests whose OCCT calls throw and are caught pass
under Wine. Not yet known: whether Windows' own unwinder does the same. Run it on Windows, or
find the frame whose unwind data is wrong (winedbg on the first-chance exception), before
treating it as a product defect. Skip it under Wine (`--skip unpatched_occt_refuses`).

