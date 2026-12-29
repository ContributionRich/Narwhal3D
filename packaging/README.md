# Packaging

This directory holds the locked release inputs, packaging notices and the release procedure.
Release steps for every platform are in [RELEASING.md](RELEASING.md).

| File | Purpose |
|---|---|
| [linux-x86_64.lock.json](linux-x86_64.lock.json) | pinned appimagetool and AppImage runtime (URL and SHA-256) |
| [linux-runtime-libs.lock.json](linux-runtime-libs.lock.json) | pinned C/C++ runtime libraries shipped in the AppImage |
| [linux-pdf.lock.json](linux-pdf.lock.json) | pinned PDF renderer payload used for PDF reference pictures |
| `linux-x86_64-dev.lock.json` | pinned downloads for development setup only; never packaged |
| [NOTICES.md](NOTICES.md) | required notices and deliberate exclusions |

## What a package contains

Every package is the native application: the welcome launcher, the native host
(`narwhal-host`, built with the `exact,dialogs` features), the geometry core with the patched
Open CASCADE kernel, the helper processes, icons and licence texts. No other application
runtime and no interpreter is packaged.

| Platform | Package | Built by |
|---|---|---|
| Linux x86_64 | AppImage | `scripts/source_tools.sh linux-release assemble` |
| Windows x86_64 | `Setup.exe` installer and portable ZIP | `scripts/build_windows_release_exact.sh` (cross-built on Linux) |
| macOS arm64 and x86_64 | experimental | cross-built on Linux, see [the macOS notes](../docs/macos-build.md) |

## Linux AppImage rules

The assembler and verifier are in `native/source_tools`. They fail closed:

- every bundled ELF must require no newer than **GLIBC 2.35** (Ubuntu 22.04), so native
  components are built in the pinned `manylinux_2_28` image;
- the host must report `NARWHAL_HOST_BUILD_FEATURES_V1=exact,dialogs;` and pass `--preflight`
  (an exact analytic cylinder is replayed and capped: two planes and one cylinder, airtight);
- every dependency of every packaged ELF must resolve inside the package, apart from glibc and
  the user's display, GPU and audio libraries;
- the exact-save helper is taken only from a separate, protocol-checked input;
- the manifest records the source revision, source epoch, host hash and build features, and the
  verifier re-checks identity and inventory on both the AppDir and the extracted AppImage.

The appimagetool executable and type2 runtime are fetched from immutable, hash-checked URLs;
assembly passes `--runtime-file`, so nothing mutable is downloaded.

## Limits

Packages are not code-signed; `.sha256` files check integrity, not who published them. Builds are
not claimed to be byte-for-byte reproducible, and there is no hosted CI release build.
