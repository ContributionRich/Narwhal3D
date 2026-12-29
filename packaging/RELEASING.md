# Release procedure

Releases are numbered `0.5.x`. Every asset of a release is built from **one** source commit.
Commands below run from the repository root; `$REVISION` and `$EPOCH` are that commit's SHA
and commit time:

```bash
REVISION=$(git rev-parse HEAD)
EPOCH=$(git show -s --format=%ct HEAD)
```

## 1. Freeze the source

- Choose the next unused version. Never move a published tag or silently replace an asset.
- Commit the version in `native/welcome/Cargo.toml` (and its lock file), the changelog and the
  release notes in `docs/release-notes/` before freezing.
- Run the complete `./run_tests.sh` on the frozen commit. An interrupted or partial run is not a
  pass, and partial runs do not add up to one.
- Build from a clean, detached checkout outside any editor project. Record compiler, SDK and
  container versions.
- `./scripts/source_tools.sh audit --root . --git-ref HEAD` checks the public source tree.

Reuse an earlier build output only when its full inputs are unchanged (source, lock files,
compiler, SDK, architecture, libraries, patches, artwork).

## 2. Linux x86_64 AppImage

Every bundled ELF must require no newer than GLIBC 2.35, so build inside the pinned
`manylinux_2_28` image, not against the build machine's libraries.

1. Patched Open CASCADE kernel, with `$ORIGIN` RUNPATH on every toolkit:
   `scripts/build_patched_occt.sh` (result in `tools/occt-patched/`).
2. Native components, one crate per run, in the portable image:

   ```bash
   scripts/source_tools.sh linux-native-build --crate CRATE --source-root . \
     --output OUTPUT --seed-target TARGET --occt-source tools/occt-patched/src \
     --occt-libs tools/occt-patched/lib
   ```

   The crates and the files each one stages are listed in `COMPONENTS` in
   `native/source_tools/src/linux_native_build.rs`.
3. Host bundle: follow [the bundle guide](../native/narwhal_host_bundle/README.md)
   (`build-owned`, `bundle`, `check`, `witness`, `report-size`). The host must be a release
   build with the `exact,dialogs` features; assembly refuses anything else.
4. Other inputs:

   ```bash
   scripts/build_brep_writer_source.sh                  # exact-save helper
   scripts/source_tools.sh document-core build --output-dir artifacts/document-core \
     --source-date-epoch "$EPOCH"
   scripts/source_tools.sh fetch-locked --cache-dir ~/.cache/narwhal3d/artifacts \
     appimagetool appimage-runtime
   scripts/source_tools.sh runtime-libs fetch --output artifacts/runtime-libs
   ```

   The PDF renderer directory must match `packaging/linux-pdf.lock.json` exactly; assembly
   verifies every file against it.
5. Assemble and verify:

   ```bash
   scripts/source_tools.sh linux-release assemble \
     --version VERSION --source-revision "$REVISION" --source-date-epoch "$EPOCH" \
     --source-root . \
     --native-host-bundle HOST_BUNDLE --native-components-dir COMPONENTS_DIR \
     --pdf-renderer-dir PDF_RENDERER_DIR --document-core-artifacts artifacts/document-core \
     --exact-save-helper-dir artifacts/brep-writer/linux-x86_64 \
     --runtime-libs-dir artifacts/runtime-libs \
     --appimagetool ~/.cache/narwhal3d/artifacts/appimagetool-x86_64.AppImage \
     --appimage-runtime ~/.cache/narwhal3d/artifacts/runtime-x86_64 \
     --output-dir dist

   scripts/source_tools.sh linux-release verify dist/Narwhal_3D-VERSION-x86_64.AppImage \
     --expected-version VERSION --expected-source-revision "$REVISION" \
     --expected-source-date-epoch "$EPOCH"
   ```
6. Smoke-test on a private virtual display with a fresh `HOME`: the welcome window reaches the
   running host; draw a box, save, reopen.
7. Portability check in a clean Ubuntu 22.04 container: `--appimage-extract`, then the host's
   `--build-features` and `--preflight`.

## 3. Windows x86_64

Both Windows assets are cross-built on Linux from the patched kernel, in the
`scripts/windows-cross.Containerfile` image:

```bash
scripts/build_windows_release_exact.sh OPENNURBS_SDIST WORK_DIR VERSION [JOBS]
```

It builds, assembles, verifies (`windows-release verify-exact`), builds the installer and, when
Wine is present, runs the preflight and installs and uninstalls the installer in a private
prefix. See [the Windows guide](../docs/windows-build.md).

Wine does not prove behaviour on Windows. Also install `Setup.exe` in a real Windows system,
start it from its shortcut, draw a box, save, reopen, and uninstall.

## 4. macOS (experimental)

Cross-build both architectures with the maintainer's own Apple SDK (never committed or
published), as described in [the macOS notes](../docs/macos-build.md):

```bash
scripts/cross_build_macos_exact.sh build arm64 OPENNURBS_SDIST WORK_DIR
scripts/cross_build_macos_exact.sh build x86_64 OPENNURBS_SDIST WORK_DIR
```

Package the result as an app in a disk image with an ad-hoc signature, and run the launcher and
host `--preflight` on an x86_64 macOS system. State in the notes what was never run (arm64 and
the window itself, unless tested on real hardware).

## 5. Publish

1. Name the assets `Narwhal_3D-VERSION-x86_64.AppImage`,
   `Narwhal_3D-VERSION-Windows-x86_64-Setup.exe` and `Narwhal_3D-VERSION-Windows-x86_64.zip`
   (the in-app update check matches these names), plus the macOS disk images. Write one
   `.sha256` per asset with `sha256sum`, after any renaming.
2. Tag `vVERSION` on the frozen commit and create a **draft** prerelease with the text from
   `docs/release-notes/VERSION.md`.
3. Upload each asset and checksum, then compare remote sizes and digests with the local files.
   Never upload SDKs, toolchain archives, private evidence or user files.
4. Publish the draft once every platform's checks have passed.
5. Check that an installed copy of the new version reports itself as current. Record the release
   URL, source commit, epoch, asset hashes and the platform tests actually run.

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
