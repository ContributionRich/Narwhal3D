# Release procedure

Linux/Windows0.4.8 is published from `d818a4328a6286cb377f7fdd108684e0e40e1768`:
AppImage, portable EXE, compatibility ZIP and their checksums passed upload verification.
The Windows EXE passed native launch/cache/normal-close/update/backup acceptance.
Every future candidate still needs its own package gates.

The Apple Silicon Mac DMG was added to the same0.4.8 release from the isolated
portability checkpoint `93dcc8c985926cd6305a5ef75919209a9318e388`. Native macOS15
qualification passed geometry, rendering, Gumball, launcher/Welcome readiness,
relocation/signature and unchanged-inventory checks. It is ad-hoc-signed, not
notarized; Gatekeeper requires explicit approval and physical-Mac coverage is limited.
Corel multiversion conversion is unavailable on Mac. The original tag and Linux/
Windows assets remain unchanged.

## 1. Select and freeze source

- Refresh public `main`, tags and releases. Choose the next unused `0.4.x` version;
  never overwrite a published tag or silently replace assets.
- Work in an external detached candidate checkout. Preserve shared working trees,
  compiler caches and existing verified artifacts. Never put scratch worktrees or
  links to downloaded runtime/dependency trees inside the editor's project.
- Review pending integrations before freezing. Record the exact commit, build epoch,
  dependencies/toolchains, eight runtime patch/icon inputs and every native component.
- Use `scripts/create_public_branch.py` and `scripts/audit_public_tree.py` as the
  public-source inventory/audit contract. Stage explicit paths only. Do not publish
  private development history, research, SDKs, credentials or unreviewed logs.

## 2. Reuse by evidence, not by filename

Compare full inputs before reusing an output: source, lockfiles, compiler/SDK,
architecture, native headers/libraries, patches and embedded artwork. New input
files matter even when old recorded files still match. Never rewrite an old
binary's provenance to make it appear current.

Preserve the old install when incrementally rebuilding. The verified portable
Linux runtime environment uses the pinned manylinux2.28 image and cached compiler
RPMs; the host's compiler or missing host Git LFS is not an equivalent environment.
Keep build/install/provenance together and record provenance only after rebuilding.

## 3. Platform entrypoints and obligations

### Linux AppImage

- Native host: `native/narwhal_host_bundle` output of an `exact,dialogs` narwhal-host
  (`--native-host-bundle`); the release runs its `--build-features` and `--preflight`.
  Build it with `build-owned ... OCCT_SRC OCCT_LIBS ...` pointing at the patched kernel
  (`scripts/build_patched_occt.sh`: `tools/occt-patched/src`, `tools/occt-patched/lib`), so
  `lib/occt/` beside `lib/libnarwhal_geometry_core.so` holds that kernel; no wheel supplies OCCT.
  The Windows package still uses the OCP wheel's OCCT DLLs until a Windows build of the
  patched kernel is qualified (separate step).
- Assembly/verification: `scripts/source_tools.sh linux-release assemble|verify`
  (Rust, `native/source_tools`); inspect `linux-release --help` before invoking.
  Compression is explicitly bounded to4 workers/512MiB, not the host CPU count.
- Native helper builds: `scripts/source_tools.sh linux-native-build` (`--occt-libs tools/occt-patched/lib`) uses the pinned portable
  image, offline dependencies, independent preserved targets and source inventories.
- Include all current native components, especially the automation library/server
  and rebuilt welcome. Verify loader precedence; development artifacts must not
  shadow packaged files.
- Scan **every ELF** for architecture, dependencies and GLIBC requirements. The
  current enforced GLIBC ceiling is2.35; historical2.28 results are not certification
  for newly rebuilt artifacts.
- Verify the extracted AppImage as well as the staging directory.

### Windows exact release

**Windows releases are built on Linux from the patched kernel only.** The output is the
exact portable folder, its deterministic ZIP with checksum, and `NAME-Setup.exe`
(`native/narwhal_windows_setup`). The legacy Python-hosted portable ZIP, its verifier
(`windows-release verify`) and the portable-EXE wrapper (`packaging/windows/portable`,
`release-orchestrate`) were retired; already-published 0.4.x assets stay unchanged on their
release pages.

- The whole release is MinGW-w64; OCCT is linked statically into
  `narwhal_geometry_core.dll` (there are no separate OCCT DLLs).
- Windows release build: `scripts/build_windows_release_exact.sh` (Linux cross build from the
  patched kernel; `windows-release assemble-exact|verify-exact`, Rust:
  `native/source_tools/src/windows_exact.rs`). `scripts/qualify_windows_installer.sh`
  installs, starts and uninstalls `Setup.exe` in a private Wine prefix.
- The existing VM has4 virtual CPUs; use4 compiler workers when measured RAM permits.
  Keep logs local to the guest and readable while writing. Losing an RDP monitor
  does not mean compilation stopped; inspect before retrying. Never restart by
  cleaning the cache. Package-only retries use `-ResumePackaging` with valid runtime
  provenance, not another source reset/rebuild.
- Icon fixtures use an isolated pinned Pillow environment selected through
  `NARWHAL3D_TEST_PYTHON`, not the shipped interpreter. Compare full decoded PNG/ICO/
  ICNS frames across zlib implementations, while retaining stored-resource hash checks.
- For real-EXE acceptance, close only the owned CAD window normally and let Welcome
  supervise shutdown. Do not simultaneously close both windows. Wait for the owned
  updater/backup publication before hashing the replacement: repeated target-file
  opens can conflict with Windows replacement sharing. Normalize extended Windows
  paths when finding the owned helper, and retain exact old/new hashes and backup
  checks. Never substitute a forced process-tree kill for normal-close acceptance.
- Check Unicode paths/arguments, CWD, exit status, read-only runtime behavior,
  interruption, low disk and rollback. Signing requires real credentials and
  Authenticode-aware payload handling; checksums are not publisher signatures.

## 4. Efficient validation

Use targeted tests and mutation checks during implementation. Do not restart the
entire product suite after each fix. Close all known failures, freeze the candidate,
then run the complete `./run_tests.sh` gate. An interrupted run is not a pass and
partial runs cannot be added together to claim one. Source-development exact-Brep
suites need the explicitly configured local `NARWHAL3D_BREP_WRITER`; record its hash.
The Linux package ships the helper from `scripts/build_brep_writer_source.sh` output via
`--exact-save-helper-dir`, never from the source tree. Package gates must run without the
override and against the packaged helper: a 0.4.9 AppImage without it stored large solids as
triangulated stand-ins that broke document observation. Windows/macOS do not ship it yet.

Do not wrap the entire suite in the heavy/GUI locks: several launchers acquire them
internally and would wait on their own parent. Coordinate resources, and use the
individual drivers' locks rather than creating that self-deadlock.

Package tests must exercise actual extracted bytes with disposable profiles and
models: native window icons/welcome, themes, input/selection, exact analytic geometry,
round trips/export, Undo, Gumball/fillets, AI permission persistence and approved box
creation/cancellation. Use deterministic local model fixtures instead of paid API
calls or private documents. Recheck inventories/hashes after testing.

Bound builds/tests, preserve desktop headroom and honor the shared heavy-build/GUI
locks. A launcher that takes its own lock must not be wrapped in the same lock.
On interruption, stop the exact owned scope/container and verify it stopped; a
closed monitoring terminal is not proof. Keep logs bounded and summarize failures.

## 5. Publish only qualified outputs

1. Prepare release-note bullets describing changes **since the previous release**.
   Include only implemented, qualified features; distinguish limitations/platforms.
2. Tag the exact packaged source. Create a GitHub draft prerelease.
3. Upload each verified application artifact and checksum individually. Never upload
   test stubs, SDK/toolchain archives, private evidence or user files.
4. Compare uploaded sizes and SHA-256 values with final local files.
5. Verify tag/source identity, names, install instructions and update discovery.
6. Publish the draft only after all required gates pass. Record the release URL,
   source/epoch, artifact paths/hashes and actual platform test results.

## 6. Add macOS to an existing release without rewriting history

When the owner authorizes a later platform addition, leave the published Linux/
Windows assets and original release tag unchanged. Qualify the complete Mac app/
DMG first. If Mac portability fixes require a later source commit, explicitly
record that platform's exact commit and publish its matching source archive or
source link and build manifest. Do not pretend it was built from the original
Linux/Windows tag. Restrict that Mac candidate to reviewed portability fixes;
do not accidentally include new overnight feature work from a moving main branch.

Upload the new Mac asset/checksum individually, verify remote sizes/digests, then
append a dated platform-addition note to the same GitHub release. It is the first
Mac release—there was no0.4.7 Mac package. Do not create another release, replace
existing assets or move tags merely to attach Mac later.

## 0.4.8 release-note topics and remaining Mac addition

The published release describes its qualified Linux/Windows changes. These topics
remain a checklist for platform-specific notes; they are not blanket support claims:

- Revised welcome with installed version and real update status.
- Refreshed tool/inspector artwork and clearer AI/Bug Report controls.
- Corrected native window icons, once rebuilt-window checks pass.
- Responses API, workspace context and automatic selected-object metadata.
- Remembered provider-scoped sharing permission, with explicit revocation.
- Separately approved analytic box/cube creation, cancellation and Undo.
- Source-only ordered bounded multi-section Sweep1 and rename-safe hybrid input;
  the binary packages refuse the multi-section route without the optional writer.
- Polygon preview/count-memory improvements and bounded CageEdit safety; do not
  claim full CageEdit deformation parity.
- Windows EXE/macOS DMG availability **only after their production gates pass**.

## Update channels (0.5.x)

The welcome window's update check matches these asset names only:

| install | asset it matches | automatic install |
|---|---|---|
| Linux AppImage | `Narwhal_3D-<v>-x86_64.AppImage` | yes |
| Windows portable ZIP | `Narwhal_3D-<v>-Windows-x86_64.zip` | no for the exact layout: the in-place ZIP updater refuses it and the user downloads the new ZIP |
| Windows installer (its shortcut passes `--package-format windows-setup`) | `Narwhal_3D-<v>-Windows-x86_64-Setup.exe` | no: the welcome reports it; the user runs the new Setup.exe |
| macOS (experimental) | none | no: update manually from the release page |

Release tooling accepts `0.4.x` and `0.5.x` versions only. Launchers released on the 0.4.x
line parse only 0.4 tags, so once v0.5.0 exists they report "Update check unavailable";
those users download 0.5 once by hand.
