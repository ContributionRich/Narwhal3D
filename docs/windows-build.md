# Windows notes

Windows x86_64 is offered as a per-user installer (`Setup.exe`) and as a portable ZIP. Both are
cross-built on Linux with the exact geometry kernel.

- **Installer:** needs no administrator rights and installs into
  `%LOCALAPPDATA%\Programs\Narwhal3D`, with a Start-menu shortcut and `.3dm` association.
- **Portable ZIP:** extract the whole folder and run `Narwhal3D.exe` (`Narwhal3D.cmd` does the same, kept for compatibility).

The builds are not code-signed, so SmartScreen may ask you to choose **More info → Run anyway**.
The external MCP server is not available on Windows yet.

## Exact native host cross build (maintainers, no Windows machine)

MEASURED 2026-12-24 on Linux, Wine 11.21 (host) and 11.23 (container). One script builds
the Windows x86_64 native host **with** the exact OCCT kernel:

```sh
scripts/cross_build_windows_exact.sh OPENNURBS_SDIST WORK_DIR [JOBS]
```

It builds, offline and from pinned inputs only:

1. OCCT V8_0_1 (`vendor/occt-src`, commit `b8f597c6…` checked) plus the whole
   `native/geometry_core/occt_patches` series, **static**, MinGW-w64 GCC 16.2.1 (msvcrt), the
   20 toolkits geometry_core links (~45 min at 12 jobs; cached by a stamp of commit, series
   hash and compiler version);
2. `narwhal_geometry_core.dll` (feature `patched-occt`; OCCT and libstdc++ inside);
3. openNURBS from the pinned, hash-checked openNURBS source archive (`build_opennurbs_cross.sh`);
4. `narwhal-host.exe --features exact,dialogs` and `narwhal-converter-supervisor.exe`
   (the exact Cap worker supervisor, required by the preflight);
5. `WORK_DIR/dist`: the three files and `BUILD-INFO` (inputs, tool versions, SHA-256). If
   `wine` is present it then runs, in a private WINEPREFIX, `--build-features` (must say
   `exact,dialogs`) and `--preflight`.

The pinned toolchain is `scripts/windows-cross.Containerfile` (Fedora 45 by digest, exact
package versions, rust 1.95.0). With podman:

```sh
podman build --network host -t narwhal-win-cross -f scripts/windows-cross.Containerfile scripts
podman run --rm --network none -v "$PWD:/src:Z" -v "$OCCT_SRC:/occt:Z" -v "$WORK:/work:Z"   -v "$CARGO_HOME/registry:/cargo/registry:Z" -e CARGO_HOME=/cargo -e HOME=/work/home   -e NARWHAL_OCCT_PRISTINE_SOURCE=/occt narwhal-win-cross   bash -c 'git config --global --add safe.directory "*"; /src/scripts/cross_build_windows_exact.sh /work/OPENNURBS_SDIST.tar.gz /work/out 12'
```

(`--network none`: the cargo registry mounted must already hold the locked crates.)

Results, both on the host toolchain and in the container:

* `--build-features` prints `NARWHAL_HOST_BUILD_FEATURES_V1=exact,dialogs;`;
* `--preflight` prints `[narwhal3d] required native startup checks passed`: the exact
  cylinder replay is `{PLANE: 2, CYLINDER: 1}`, airtight, `12 pi`, and the supervised exact
  Cap (supervisor + `--geometry-worker`, Windows job objects) closes it exactly again;
* the exe imports only Windows system DLLs and `narwhal_geometry_core.dll`;
* geometry_core's library tests, Windows build under Wine with the patched kernel: 243 pass,
  1 fails (`brep_description_shares_topology_and_spells_exact_numbers`, the msvcrt/glibc
  last-bits `sin`/`cos` difference described under "Exact geometry (OCCT) on Windows" in
  `native/narwhal_host_bundle/WINDOWS.md`). `recipe_bevels::occt_patch_series_makes_these_exact`
  is intermittent under Wine: it passed in the first full run, then did not return in 5 to
  25 minutes in three later runs (alone or with the suite). Not diagnosed yet.

Two fixes were needed: the MinGW adapter compile in `native/geometry_core/build.rs` did not
pass `-DNARWHAL_OCCT_PATCHED=1`, so a `patched-occt` DLL failed to link
(`narwhal_occt_adapter_patched_kernel` undefined); and `native/narwhal_host/src/supervised.rs`
looked for `narwhal-converter-supervisor` / `narwhal-host` without the `.exe` suffix, so the
Windows preflight refused exact Cap ("geometry supervisor ... was not found").

Not covered: byte-identical builds across build directories (paths are embedded, so the
host and container builds hash differently), the cross-platform maths-library rounding
above, MSVC, signing. The script publishes nothing.
## Exact native host release (built on Linux)

`scripts/build_windows_release_exact.sh OPENNURBS_SDIST WORK VERSION [JOBS]` produces the
whole Windows x86_64 release on a Linux machine (run it in `scripts/windows-cross.Containerfile`):
the exact host, geometry core and supervisor (`cross_build_windows_exact.sh`), the welcome
launcher, the exact-save helper `brep_writer` (MinGW-w64, linked with the same pinned
openNURBS as the host), then `narwhal-source-tools windows-release assemble-exact` and
`verify-exact` (`native/source_tools/src/windows_exact.rs`). Output in `WORK/release`:

* `Narwhal_3D-<v>-Windows-x86_64/` -- the portable folder: run `Narwhal3D.exe` (GUI launcher, `native/windows_launcher`) or `Narwhal3D.cmd`;
* `Narwhal_3D-<v>-Windows-x86_64.zip` and `.zip.sha256` (deterministic: fixed stamps).

`verify-exact` refuses a missing or extra file, any hash/size not in
`app/windows-exact-manifest.json`, a host without the `exact,dialogs` marker or not linking the
shipped geometry DLL, a PE import that is neither shipped nor a Windows system DLL (a MinGW
runtime DLL), a welcome without its launch contract, a helper without `ONBREP 1`, and any
interpreter payload or retired runtime folder. Tests:
`cargo test --lib windows_exact` in `native/source_tools`.

MEASURED under Wine 11 (private prefix, no display): `Narwhal3D.cmd` -> welcome `--launch`
-> `narwhal-host --preflight` ("required native startup checks passed") -> hand-over to the
supervising welcome window; `narwhal-host --preflight` alone passes (exact cylinder +
supervised Cap); `brep_writer --version` = `brep_writer ONBREP 1 opennurbs 2425133316`.

Installer: the script also builds `NAME-Setup.exe` (`native/narwhal_windows_setup`, fully
packaged Rust, the portable folder embedded, uncompressed) next to the ZIP. Its Start-menu
shortcut and `.3dm` open command start `app\runtime\windows-x86_64\bin\narwhal-welcome.exe
--launch --root FOLDER\app` (the document after `--`), as `Narwhal3D.cmd` does, and
`scripts/qualify_windows_installer.sh` installs it silently in a private prefix, starts that
target (geometry core resolved, host preflight passes), uninstalls and fails on anything left.

PDF Pictures: step 2c runs `scripts/build_windows_pdf.sh` (static Poppler 24.08.0
`pdfinfo.exe`/`pdftoppm.exe`, MinGW-w64, every tarball pinned in `packaging/windows-pdf.lock`;
set `NARWHAL_WINDOWS_PDF_SOURCES` to them, fetched once with `build_windows_pdf.sh --fetch DIR`).
`assemble-exact --pdf-renderer` ships them beside the host with their licences in
`app/licenses/pdf/` and the corresponding source (every tarball + the build script) in
`app/pdf-source/`. `verify-exact` refuses a missing renderer, licence or source tarball, a
tarball whose SHA-256 differs from the lock, a renderer importing a non-system or any
socket/HTTP DLL, and a `narwhal-picture-pdf.exe` built without the Windows containment.
MEASURED under Wine 11.21: the packaged helper renders the public two-page fixture to the
byte-identical PNG the Linux route produces, and a real 9-page PDF pixel-identically.

Not done: MSVC, code signing, physical-GPU acceptance, byte reproducibility across build directories.
