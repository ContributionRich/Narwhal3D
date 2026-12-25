# Linux x86_64 AppImage packaging

This directory defines the fail-closed AppImage scaffold for the public Narwhal 3D source branch.

## Current 0.4.9 pipeline

Use [RELEASING.md](RELEASING.md) for current Linux AppImage, Windows managed EXE
and compatibility ZIP preparation. The 0.4.7 measurements and commands below
are preserved historical evidence, not certification of a new package.

## Historical 0.4.7 early-prerelease version and host baseline

Narwhal 3D remains an extremely early prerelease. The assembler and verifier accept only `0.4.x` package versions until the project owner explicitly lifts that cap; this release is `0.4.7`, not `0.5.0`. Its Linux asset is `Narwhal_3D-0.4.7-x86_64.AppImage`. Final shipping-asset gates passed for both platforms; Windows build and acceptance evidence is recorded separately in [the Windows guide](../docs/windows-build.md).

A release runtime must also require no newer than **GLIBC 2.35**, the baseline from Ubuntu 22.04 (the oldest Ubuntu LTS still in standard support in 2026). Every regular ELF in the runtime is checked with `readelf --version-info` before assembly and again after extraction. This gate exists because the 0.4.0 runtime was built on glibc 2.43 and the AppImage catalog measured immediate startup failure on its older supported test system. Build native Linux release runtimes in an Ubuntu 22.04 container or equivalent old supported base; assembling on a newer host does not make a newer-linked executable portable.

The 0.4.7 AppImage has been built and its inventory verified: all 290 bundled ELFs require at most GLIBC 2.28. Its portable native runtime and welcome have been rebuilt with the current UI patches and matching native components. The separate source-development runtime and welcome still require GLIBC 2.43 and must not ship. Use `--version 0.4.7` for assembly and `--expected-version 0.4.7` for verification; every reassembled final candidate must pass the same gates.

## Shipping 0.4.7 source and evidence

The AppImage is **437,832,184 bytes**, SHA-256 `6097aa60cdc8702e59370f83b66d13a6de42da2c3b10c0a4cc3cded753cd67a9`. Both shipping assets use frozen public source revision `94534c954dc77f1f1d22f2be6064bedcc8cd1f5b`, source epoch `1793144099`. The release tag identifies that asset-build revision; this documentation follow-up does not require a repackage. See [both asset checksums](../docs/technical-reference.md#release-source-and-integrity).

Final Linux source release gates, including the full suite, passed. The AppDir and actual extracted-AppImage verifiers passed before and after package acceptance, checking source binding, native provenance, imports and inventory. All 809 packaged source/license/launcher files match the frozen source; all nine native components match verified artifacts. Negative controls rejected wrong revisions, epochs and source/native/runtime hashes.

Actual shipping-archive GUI acceptance used NVIDIA/OpenGL: Gumball mouse extrusion then scale 24/24, render quality 47/47, preferences write/restore 183/193 checks, window overlays 105/105, component/fillet interaction 74/74, and shell interaction 73/73. Background Gumball checks passed 47/47 and all 28 meshed-master transform/round-trip combinations passed. Clean-copy and overlay mutations went RED; restored production paths passed. All 8,650 extraction inventory entries and the final archive digest remained unchanged.

The AppImage is unsigned: a SHA-256 checksum is integrity evidence, not publisher authentication. Pristine Ubuntu-desktop and optional GPU-backend acceptance remain open. Standard desktop libraries and optional AMD HIP/Intel Level Zero drivers remain host-provided; the GLIBC ceiling does not certify those environments.

## Locked release inputs

The release consumes two entries of `linux-x86_64.lock.json`: appimagetool 1.9.1 x86_64 and the separate type2 `appimage-runtime` tag `20251108`, both pinned to immutable versioned URLs and SHA-256 digests. There are no `latest` or `continuous` artifact URLs. Assembly requires both files and passes `--runtime-file runtime-x86_64`, preventing appimagetool from downloading a mutable continuous runtime. The lock's other entries are development-bootstrap inputs only and never enter an AppImage.

## Native host

The AppImage ships no application runtime other than the native modeling host. `narwhal-host` (built with `--features exact,dialogs`), its geometry core and the patched OCCT toolkits come from a `native/narwhal_host_bundle` output (`--native-host-bundle`) and are staged under `usr/lib/narwhal3d/runtime/linux-x86_64/` (`bin/`, `lib/`, `lib/occt/`) with link-time `$ORIGIN` RUNPATH, so the host loads without `LD_LIBRARY_PATH`. The welcome launcher finds the same `lib/occt` folder for the packaged native components.

Assembly and verification execute the host itself under a clean environment: `narwhal-host --build-features` must print `NARWHAL_HOST_BUILD_FEATURES_V1=exact,dialogs;`, and `narwhal-host --preflight` must pass (exact replay and supervised Cap of an analytic cylinder: 3 faces `{PLANE: 2, CYLINDER: 1}`, airtight). The manifest identity binds `host_binary_sha256` and `host_build_features`; a `tools/` tree or any retired runtime identity field is refused. No interpreter is packaged or run.

## AppImage assembly

`scripts/source_tools.sh linux-release assemble` (`native/source_tools/src/linux_assemble.rs`) accepts only a release-feature native host bundle that passes its own preflight. Before copying anything, it requires a sanitized public `narwhal3d/` package. The reviewed built-in `cdr_reader.py` and `cdr_writer.py` are included; private `kernel/brep_writer.cpp` and every file or symlink below `kernel/bin/` are forbidden in the source package. Their presence is an error, never an ignore rule or silent omission. The exact-save helper is staged into `kernel/bin/` only from the separate `--exact-save-helper-dir` input. It stages:

- root `AppRun`, `narwhal3d.desktop`, `narwhal3d.png`, and `.DirIcon`;
- the launcher, `narwhal3d/` package, launch assets, the native host bundle at `runtime/linux-x86_64`, packaging provenance, and notices under `usr/lib/narwhal3d/`;
- all nine mandatory native components, including the native `narwhal-welcome` startup window;
- the C/C++ runtime libraries from `--runtime-libs-dir` (`runtime-libs fetch`) under `usr/lib/narwhal3d/lib`, with libstdc++/libgcc_s in `lib/cxx` (the welcome supervisor uses the host pair instead only when the host's libstdc++ is newer);
- mandatory `LICENSE`, `THIRD_PARTY_NOTICES`, and the complete `licenses/` directory, including `licenses/AppImage-MIT.txt`.

Before inventory hashing, the assembler renders exactly one `X-AppImage-Version=<release version>` line into the root desktop entry. This prevents appimagetool from appending the field after hashing; the desktop remains part of the manifest and any byte mutation still fails verification.

The assembler invokes only the locked appimagetool with `--appimage-extract-and-run` and `--runtime-file` pointing to the separately verified type2 runtime; no runtime network fallback is permitted. It must produce `Narwhal_3D-<version>-x86_64.AppImage` plus its SHA-256 sidecar. The verifier checks the staged AppDir and extracts the AppImage without FUSE to re-check identity, inventory, imports, native provenance, forbidden paths, and symlinks.

## Honest CI limitation

The public lock does not yet pin the OCCT source build, compiler/container image, or complete native build dependency graph. Therefore `.github/workflows/linux-release.yml` validates only the public source and packaging scaffold. It intentionally does **not** build an AppImage or upload a release artifact.

The frozen 0.4.7 shipping candidate passed the final sanitized-source and asset gates: excluded-payload, native marker, branding, dependency import, AppDir and extracted-AppImage verification, plus the full source suite and packaged acceptance described above. Windows independently passed its engineering build, directory/ZIP verification and extracted-ZIP acceptance; its software-rendered VM GUI evidence does not certify a physical GPU. Future candidates still require their own gates. The scaffold does not claim byte-for-byte native build reproducibility or complete native CI toolchain locking.

See `NOTICES.md` for required notices and deliberately excluded components.
