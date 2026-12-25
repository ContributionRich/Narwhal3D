# Windows build preparation

## Current 0.4.15 Windows release

The 0.4.15 **portable EXE**, `Narwhal_3D-0.4.15-Windows-x86_64.exe`, is published on the v0.4.15 GitHub release with its `.sha256` checksum. Only the EXE and checksum are published for this line; no ZIP is published. It was built from the tagged v0.4.15 source, the same source as the Linux AppImage, and includes the TracePicture helper `narwhal-picture-trace.exe`. The package includes the qualified Windows document observer and the exact-save helper `narwhal3d/kernel/bin/brep_writer-win32-amd64.exe`; its openNURBS license is `licenses/openNURBS-LICENSE.txt`.

Acceptance ran in a Windows 11 virtual machine with a software OpenGL driver, **not on a physical GPU**. The EXE is unsigned, so SmartScreen may warn. It manages its payload in a per-user cache. Users of the 0.4.8 ZIP download the EXE once; the 0.4.8 ZIP stays on the 0.4.8 release page unchanged.

See [the release procedure](../packaging/RELEASING.md) for cache reuse, source freeze, assembly and actual-package acceptance. Build completion is not GUI/update qualification. The 0.4.7 record below is historical and must not be reused as proof for a new artifact.

## Windows usability fixes after 0.4.15

The source branch fixes multi-pattern native file filters for Picture, Open and
Import, and separates Save As's proposed filename from its initial folder. Native
Windows qualification verified PNG/JPG/JPEG and native-project/3DM file visibility
and selection, Unicode paths, Save As naming/new paths, and cancellation. Further Save checks verified full `.narwhal` completion,
explicit extensions, and refusal to overwrite an existing completed destination
after the user declines its confirmation. This is
dialog qualification, not a claim that placeholder project-list fixtures were
opened as documents.

Normal welcome/runtime/preflight launch is console-free on Windows. Runtime
diagnostics are retained under `%LOCALAPPDATA%\Narwhal3D\logs` (or the temporary
directory when LOCALAPPDATA is unavailable). Developers can explicitly request
a console with `NARWHAL3D_DEBUG_CONSOLE=1`. Errors and startup-readiness monitoring
remain active; graphical dialogs are not hidden. An owned real Windows launch
with the rebuilt welcome and the qualified 0.4.15 runtime reached four viewports,
reported no console handle before bootstrap or during sampling, retained logs,
and exited both processes normally. This used software OpenGL, not a physical
GPU, and was not acceptance of a newly assembled portable EXE. These source changes are not
retroactively included in the published 0.4.15 EXE.

### Download trust and publisher signing

The published 0.4.15 EXE has no Authenticode signature. Browser download warnings,
SmartScreen reputation and an unknown-publisher prompt are distinct from application
console behavior. A checksum verifies downloaded bytes, not publisher identity.
Use the official release page; do not disable Windows security to install it.

A verified-publisher release requires maintainer-controlled, trusted code-signing
credentials and a qualified signing/verification step. Self-signing or changing
file names is not a substitute. Even a newly signed build is not a promise that
every browser or reputation warning disappears immediately. Signing credentials
are not included in this repository; no signed release is claimed here.

## Historical 0.4.7 baseline

Narwhal 3D's **0.4.7 Windows x86_64 portable ZIP** is an unsigned early preview, with asset name `Narwhal_3D-0.4.7-Windows-x86_64.zip`. It contains a native MSVC-built runtime, Windows CPython/OpenCASCADE dependencies, Rust native components, the native startup welcome window, and `Narwhal3D.exe`; it is not a renamed or wrapped Linux binary. Extract the complete folder and keep `Narwhal3D.exe` beside its `app` and `runtime` directories.

## Platform limitations

The ZIP remains an extremely early prerelease, not a supported Windows release or an installer. The 0.4.7 engineering build completed using a verified, unchanged native runtime; directory and ZIP verifiers passed. Actual extracted-final-ZIP WinBoat acceptance passed independently of Linux, as detailed below.

GUI acceptance used temporary Mesa llvmpipe software rendering, not a simulated UI; it is **not physical-GPU certification**. Physical-GPU acceptance, remaining internal runtime PE identity cleanup, installer/file associations, and optional signing are still open. SmartScreen may warn because the preview is unsigned.

## Measured 0.4.7 shipping evidence

- Asset: `Narwhal_3D-0.4.7-Windows-x86_64.zip`, **355,197,176 bytes**, SHA-256 `23015f7338358f7fd62fcabada325bd615d06f0eb9f0898cac3279d0eb638290`.
- Frozen public source: `94534c954dc77f1f1d22f2be6064bedcc8cd1f5b`; source epoch `1793144099` (ZIP timestamps checked at DOS two-second resolution). The release tag stays on this asset-build revision, not the separate documentation follow-up; no repackage is required.
- The engineering builder completed resume-packaging with the existing compiled runtime unchanged, after verifying 138 native/patch/resource inputs. Package Rust cores were built/probed as needed. This is verified runtime reuse, not a claim of a fresh full runtime compile.
- The exact-source public assembler used four verified native inputs. Both retained directory and final ZIP passed the public verifier before and after guest acceptance, including CRC, source/native inventory, hashes, launcher version and epoch checks.

| Actual extracted-final-ZIP gate | Passed |
|---|---:|
| Background Gumball extrusion/scale/undo/refusal | 47/47 |
| Meshed-master transform/round-trip combinations | 28/28 |
| Gumball mouse press/drag/release: extrusion dot then scale handle | 24/24 |
| Theme/preferences write | 184 checks |
| Separate-process preferences restore/read | 194 checks |
| Window overlays/seams | 112/112 |
| Analytic representation, including fresh-process write/reopen | All six representation gates |

The real foreground window ran at UI scale 1.0 and the native Window overlay callback drew successfully. Import guards checked packaged application, OCP and rhino3dm origins and hashes; no fake application or geometry modules were used. Every acceptance suite exited successfully with its required markers and no asynchronous Python tracebacks.

WinBoat's display-only driver could not provide the required WGL context, so GUI tests used **Mesa 26.2.4 llvmpipe (LLVM 23.1.2), OpenGL 4.6**. Two pinned driver DLLs were temporarily added only to the disposable guest extraction. The temporary driver was removed, along with test-generated bytecode and owned test files, and the exact **7,705-file package inventory restored** and hash-checked. Neither driver DLL is in the shipping ZIP; its digest never changed.

The standalone geometry audit was adapted privately to import real packaged modules under the extracted runtime. A separate meshed-master negative-control fixture needed a real unmeshed OCCT copy because the shipping proxy producer already meshes its master; its assertions and all 28 production-path combinations were retained. These were harness adaptations, not production package edits. SHA-256 checks integrity, not publisher authentication; the ZIP is not signed.

## Exact native host cross build (maintainers, no Windows machine)

MEASURED 2026-12-24 on Linux, Wine 11.21 (host) and 11.23 (container). One script builds
the Windows x86_64 native host **with** the exact OCCT kernel:

```sh
scripts/cross_build_windows_exact.sh RHINO3DM_8_35_SDIST WORK_DIR [JOBS]
```

It builds, offline and from pinned inputs only:

1. OCCT V8_0_1 (`vendor/occt-src`, commit `b8f597c6…` checked) plus the whole
   `native/geometry_core/occt_patches` series, **static**, MinGW-w64 GCC 16.2.1 (msvcrt), the
   20 toolkits geometry_core links (~45 min at 12 jobs; cached by a stamp of commit, series
   hash and compiler version);
2. `narwhal_geometry_core.dll` (feature `patched-occt`; OCCT and libstdc++ inside);
3. openNURBS from the hash-checked rhino3dm 8.35.0 sdist (`build_opennurbs_cross.sh`);
4. `narwhal-host.exe --features exact,dialogs` and `narwhal-converter-supervisor.exe`
   (the exact Cap worker supervisor, required by the preflight);
5. `WORK_DIR/dist`: the three files and `BUILD-INFO` (inputs, tool versions, SHA-256). If
   `wine` is present it then runs, in a private WINEPREFIX, `--build-features` (must say
   `exact,dialogs`) and `--preflight`.

The pinned toolchain is `scripts/windows-cross.Containerfile` (Fedora 45 by digest, exact
package versions, rust 1.95.0). With podman:

```sh
podman build --network host -t narwhal-win-cross -f scripts/windows-cross.Containerfile scripts
podman run --rm --network none -v "$PWD:/src:Z" -v "$OCCT_SRC:/occt:Z" -v "$WORK:/work:Z"   -v "$CARGO_HOME/registry:/cargo/registry:Z" -e CARGO_HOME=/cargo -e HOME=/work/home   -e NARWHAL_OCCT_PRISTINE_SOURCE=/occt narwhal-win-cross   bash -c 'git config --global --add safe.directory "*"; /src/scripts/cross_build_windows_exact.sh /work/rhino3dm-8.35.0.tar.gz /work/out 12'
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
above, MSVC, signing, and an installer carrying the exact host. Nothing is published.
## Reproducing the Windows build environment

Download [`scripts/collect_windows_build_info.ps1`](../scripts/collect_windows_build_info.ps1) onto the Windows desktop. Open PowerShell in that folder. In the PowerShell window already open, run:

```powershell
Set-ExecutionPolicy -Scope Process Bypass
.\collect_windows_build_info.ps1
```

Alternatively, start a specific host explicitly:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\collect_windows_build_info.ps1
pwsh.exe -NoProfile -ExecutionPolicy Bypass -File .\collect_windows_build_info.ps1
```

Administrator rights are not required. To omit the HTTPS reachability checks, append `-SkipNetworkChecks` to any invocation.

The script creates these beside the user's normal Desktop files:

```text
Narwhal3D-Windows-Collection-YYYYMMDD-HHMMSS-milliseconds-random\
Narwhal3D-Windows-Collection-YYYYMMDD-HHMMSS-milliseconds-random.zip
```

The folder contains a readable report, a JSON report, sharing instructions, and the collector's SHA-256. It does not build software, install packages, request elevation, or upload anything.

Review the generated files before sharing the ZIP.

## Information collected

Only build-relevant information is recorded:

- Windows version, build, and architecture;
- 64-bit PowerShell status;
- CPU core/thread counts and total RAM;
- GPU names, driver versions, and reported adapter memory;
- free space on the system drive;
- Windows long-path status;
- Visual Studio installations containing the MSVC x64 C++ tools;
- Windows SDK and Developer Command Prompt status;
- availability and versions of Git, CMake, Ninja, Python, MSVC, Rust, Cargo, and Inno Setup;
- HTTPS reachability for the exact Narwhal/Blender revisions and Windows dependency wheels.

Paths beneath the user profile and occurrences of the Windows user name are redacted. The collector deliberately does not gather computer/user names, serial numbers, IP or MAC addresses, Wi-Fi details, complete environment variables, registry exports, personal files, browser data, or CAD documents.

## Prepare a machine with no build tools

When the report shows no native toolchain, install these from their official installers or Windows Package Manager, reviewing each installer normally:

1. **Visual Studio 2022 Build Tools or Community** with **Desktop development with C++**, MSVC v143, a current Windows 10/11 SDK, and CMake tools.
2. **Git for Windows**, **CMake**, **Ninja**, **Python 3.13 x64**, and **Subversion**.
3. Enable Windows long-path support and Git `core.longpaths`.
4. Restart Windows so the SDK, compiler, and PATH changes are visible.

Rust 1.95.0 is required by the current build script for the bundled document, converter, Grid Snap, native Explorer-dialog, and exact geometry components. Inno Setup remains optional until installer work begins. Automated package installation is deliberately deferred because Windows Package Manager cannot reliably add a missing Visual Studio workload to every already-installed/current Build Tools configuration.

After restarting, run the collector again and return the new collection ZIP.

## Build a new engineering candidate

The fresh report determines the exact bootstrap route and prevents repeatedly asking the Windows user to install or diagnose tools by hand. The example below creates a new 0.4.7 engineering candidate; the shipping asset above is already validated. Supply its frozen public source revision to target the same source, or an explicitly audited revision for a future candidate. A new build must pass its own verification and acceptance gates.

When Visual Studio C++, Git, Git LFS, CMake, Ninja, Python 3.13, long paths, free disk, and a pagefile are ready, download [`scripts/build_windows_blender_engineering.ps1`](../scripts/build_windows_blender_engineering.ps1) to the Desktop and run from ordinary 64-bit PowerShell. (This is the Blender-based engineering route; [`scripts/build_windows_preview.ps1`](../scripts/build_windows_preview.ps1) now builds the native host instead, with Rust and MSVC only.)

```powershell
Set-Location ([Environment]::GetFolderPath('Desktop'))
$Revision = "PASTE_THE_40_CHARACTER_PUBLIC_SOURCE_COMMIT"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\build_windows_blender_engineering.ps1 `
  -NarwhalRevision $Revision `
  -Version 0.4.7
```

The engineering build uses the dedicated no-space path `C:\Narwhal3D-build`, resets only clones owned by that marked workspace, and can be rerun after a failure. It follows Blender's official Windows flow from the Blender source directory, but separates configuration and compilation so Ninja is limited to four jobs on the measured 12 GiB machine. It:

1. fetches the explicitly supplied 40-character Narwhal public source revision and the pinned Blender revision, then verifies both origins;
2. downloads Blender's matching Windows libraries through `make.bat update`;
3. applies every anchor-checked Narwhal native patch;
4. configures Visual Studio 2022 x64 Release with Ninja and builds one deterministic output directory;
5. installs SHA-256-locked CPython 3.13 Windows wheels for `rhino3dm` and Open CASCADE into the copied runtime;
6. builds the pure/Grid Snap, selection, native Explorer-dialog, and exact geometry cores with MSVC against pinned inputs;
7. proves native Save/Open, Grid Snap, platform ABI/imports, and an airtight Rust BinTools geometry move before packaging;
8. asserts packaged paths, version banner and dependency versions, then runs the packaged bootstrap headlessly;
9. creates, inventories, and hashes an atomic engineering ZIP on the Desktop;
10. always creates a small reviewable Desktop result ZIP when a phase fails.

Return both ZIP files named by the script. Its large ZIP is an engineering candidate until `scripts/source_tools.sh windows-release verify` (Rust: `native/source_tools/src/windows_release.rs`) and the release acceptance checks pass. The shipping 0.4.7 ZIP passed those gates as recorded above; that result does not certify a newly assembled candidate. Installer/file associations, complete internal PE identity replacement, physical-GPU gates, and optional signing remain open.

Code signing is a separate release credential. An unsigned preview can be tested, but Windows SmartScreen may warn when it is launched.

## CorelDRAW boundary

Narwhal's checked built-in codec handles the supported CDR v15 subset without external software. Pinned TraceDraw Rust crates are compiled into Narwhal's bundled helper for CDR v16-v18 Import/Open and opt-in v17 Export/Print. Unsupported generations and structures may use an explicitly configured local CLI fallback; malformed files are refused rather than silently changing parsers. The collector may probe a legacy TraceDraw evaluation URL for reachability, but that mutable nightly is not downloaded and is not treated as release provenance or a release input.

## Exact native host release (built on Linux)

`scripts/build_windows_release_exact.sh RHINO3DM_8_35_SDIST WORK VERSION [JOBS]` produces the
whole Windows x86_64 release on a Linux machine (run it in `scripts/windows-cross.Containerfile`):
the exact host, geometry core and supervisor (`cross_build_windows_exact.sh`), the welcome
launcher, the exact-save helper `brep_writer` (MinGW-w64, linked with the same rhino3dm 8.35
openNURBS as the host), then `narwhal-source-tools windows-release assemble-exact` and
`verify-exact` (`native/source_tools/src/windows_exact.rs`). Output in `WORK/release`:

* `Narwhal_3D-<v>-Windows-x86_64-exact/` -- the portable folder: run `Narwhal3D.cmd`;
* `Narwhal_3D-<v>-Windows-x86_64-exact.zip` and `.zip.sha256` (deterministic: fixed stamps).

`verify-exact` refuses a missing or extra file, any hash/size not in
`app/windows-exact-manifest.json`, a host without the `exact,dialogs` marker or not linking the
shipped geometry DLL, a PE import that is neither shipped nor a Windows system DLL (a MinGW
runtime DLL), a welcome without its launch contract, a helper without `ONBREP 1`, and any
interpreter payload (`.py/.pyc/.pyd`, a Blender folder). Tests:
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

Not done: the legacy
`windows-release assemble`/`verify` format is not produced (it requires the document-observer
`.pyd` paired with a qualified Windows Python host, i.e. the retired Blender-era payload);
MSVC, code signing, physical-GPU acceptance, byte reproducibility across build directories.
