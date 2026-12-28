# macOS build

macOS builds are **experimental**. They are cross-built on Linux, are only ad-hoc signed and not
notarized, and have not been used on a real Mac. macOS never blocks a Linux or Windows release.
This page covers how maintainers build the native host for it.

## Exact native host cross build (maintainers, no Mac)

One script builds the macOS native host **with** the exact OCCT kernel, for `arm64`
(Apple silicon) or `x86_64`, on Linux with [osxcross](https://github.com/tpoechtrager/osxcross):

```sh
scripts/cross_build_macos_exact.sh toolchain SDK_TARBALL OSXCROSS_DIR [JOBS]   # once
NARWHAL_OSXCROSS=OSXCROSS_DIR/target \
  scripts/cross_build_macos_exact.sh build ARCH OPENNURBS_SDIST WORK_DIR [JOBS]
```

**The Apple SDK is not ours to redistribute.** The maintainer supplies `SDK_TARBALL`
(for example `MacOSX15.5.sdk.tar.xz`, packaged from Xcode as osxcross describes). It is
only ever read from the path given and extracted inside `OSXCROSS_DIR`: never commit it,
never copy it into an image, never publish `OSXCROSS_DIR`. The `toolchain` step deletes
its own build tree (which holds a second extracted copy) when it finishes. It needs the
network: osxcross clones `xar`, `apple-libtapi` and `cctools-port` itself.

`build` runs offline (`cargo --offline --locked`) from pinned inputs only:

1. OCCT V8_0_1 (`vendor/occt-src`, or `NARWHAL_OCCT_PRISTINE_SOURCE`; commit `b8f597c6…`
   checked) plus the whole `native/geometry_core/occt_patches` series, as **dylibs** with
   install names `@rpath/libTK<name>.dylib` and the single rpath `@loader_path` (CMake's
   default build-tree rpath, an absolute build path, is replaced; the toolkits find each
   other in one directory); only the 20 toolkits geometry_core links are built; cached by a
   stamp of commit, series hash, target, compiler and deployment target;
2. `libnarwhal_geometry_core.dylib` (feature `patched-occt`), install name
   `@rpath/libnarwhal_geometry_core.dylib`, rpath `@loader_path/occt`;
3. openNURBS from the pinned, hash-checked openNURBS source archive (`build_opennurbs_cross.sh`);
4. `narwhal-host --features exact,dialogs`, rpaths `@loader_path` and `@loader_path/occt`;
5. `narwhal-converter-supervisor` (the exact Cap worker supervisor);
6. `WORK_DIR/dist-ARCH`: `narwhal-host`, the supervisor, the geometry_core dylib, `occt/`
   with every toolkit built (the 20 and their dependencies), and `BUILD-INFO` (inputs, tool versions, SHA-256 of every file).

Then it checks what can be checked without a Mac, and fails if any check fails:

* every file is Mach-O for `ARCH`;
* on arm64, every file carries a code signature (ld64 signs ad hoc; Apple silicon loads no
  unsigned code);
* every load command is a system library (`/usr/lib`, `/System/Library`) or an `@rpath/`
  name that resolves, through that image's own `@loader_path` rpaths, to a file in `dist`;
* no rpath or install name holds a build directory;
* `narwhal-host` contains `NARWHAL_HOST_BUILD_FEATURES_V1=exact,dialogs;`.

`BUILD-INFO` records `git rev-parse HEAD`, or `NARWHAL_SOURCE_REVISION` when the tree is
not a checkout (an exported copy).

The deployment target is `MACOSX_DEPLOYMENT_TARGET`, default `11.3`.

The pinned toolchain is `scripts/macos-cross.Containerfile`: Fedora 45 by digest, exact
clang/lld/llvm, cmake and ninja versions, rust 1.95.0 with both Darwin targets, and the
osxcross source at a pinned commit (not built: building it needs the SDK). With podman:

```sh
podman build -t narwhal-mac-cross -f scripts/macos-cross.Containerfile scripts
podman run --rm --userns=keep-id -v "$PWD:/src" -v "$PRIVATE:/private" narwhal-mac-cross \
  /src/scripts/cross_build_macos_exact.sh toolchain /private/MacOSX15.5.sdk.tar.xz /private/osxcross 8
podman run --rm --network none --userns=keep-id -v "$PWD:/src" -v "$PRIVATE:/private" \
  -v "$OCCT_SRC:/occt:ro" -v "$WORK:/work" -v "$CARGO_HOME/registry:/cargo/registry" \
  -e CARGO_HOME=/cargo -e HOME=/tmp -e NARWHAL_OCCT_PRISTINE_SOURCE=/occt \
  -e NARWHAL_OSXCROSS=/private/osxcross/target narwhal-mac-cross \
  /src/scripts/cross_build_macos_exact.sh build arm64 /work/OPENNURBS_SDIST.tar.gz /work/out 8
```

The osxcross tools carry an absolute rpath to `OSXCROSS_DIR/target/lib`, so mount
`OSXCROSS_DIR` at the same path in both runs. The registry mounted for `build` must already
hold the locked crates, including the macOS-only ones (`rfd`'s AppKit bindings).

### Source changes for Mach-O

* `native/host_scene/build.rs`: allows `*-apple-darwin`; compiles `scene.cpp` with the target
  compiler (`CXX_<target>`, then `TARGET_CXX`, then `CXX`; a cross build without one fails by
  name instead of using the host `c++`); links `c++` and the OCCT toolkits and geometry_core
  by `-l<stem>` (ld64 has no GNU `-l:file` form, so the `+verbatim` names cannot be used).
* `native/narwhal_host/build.rs`: with `exact` on Mach-O, the binaries get the rpaths
  `@loader_path` and `@loader_path/occt` (a library's `rustc-link-arg` never reaches the final
  link, so host_scene cannot add them).
* `native/geometry_core/build.rs`: the dylib's install name is `@rpath/…` instead of the
  absolute build path every dependent image would otherwise record.
* `native/narwhal_host/cpp/opennurbs_link.rs`, `scripts/build_opennurbs_cross.sh`: both Darwin
  architectures; the glue links openNURBS, zlib and libc++.
* `native/converter_supervisor`: on macOS the worker gets no `RLIMIT_AS` (MEASURED: macOS
  Sonoma 14.8.9 x86_64 returns `EINVAL`, so the preflight failed with "exact Cap: ...
  could not start converter: Invalid argument (os error 22)"). The `--memory-mib` limit is
  enforced instead by a watchdog thread that reads the worker's resident size every 10 ms
  (`proc_pidinfo`, `PROC_PIDTASKINFO`) and SIGKILLs its process group once it is over the
  limit, the same "terminated by signal 9" report as a kernel kill. It is polled, so a burst
  within one interval can overshoot briefly. Linux and Windows are unchanged.

### Results

MEASURED 2026-12-24, container toolchain above, osxcross `76d9dc15`, SDK 15.5, deployment
target 11.3: both `arm64` and `x86_64` build, and every check above passes for both (31
Mach-O files each: host, supervisor, geometry_core and 28 OCCT toolkits; ~90 MB).

The `x86_64` dist was then run on a macOS Sonoma 14.8.9 (x86_64) virtual machine with no
developer tools installed:

* `narwhal-host --build-features` prints `NARWHAL_HOST_BUILD_FEATURES_V1=exact,dialogs;`
  (dyld resolved every `@rpath` library from the copied folder);
* `narwhal-host --preflight` prints `[narwhal3d] required native startup checks passed`
  (exact cylinder replay and supervised exact Cap), exit 0, after the supervisor fix;
* the supervisor with `--memory-mib 64` kills a worker allocating 400 MB (signal 9) and
  lets it finish with `--memory-mib 1024` or no limit; with the watchdog's comparison
  disabled the 64 MiB worker finished (mutation seen RED).

### Not covered

* **arm64 is built and checked, never run**: Apple-silicon macOS cannot be virtualised on
  x86 hardware. It needs a real Apple-silicon Mac for `--build-features` and `--preflight`.
* The window: the VM has no Metal device, so the GUI, file dialogs and drawing are untested.
* The test suites have not been run on macOS from this build.
* From contributor reports (PR #1349, measured on macOS, not merged here): `/proc` is absent,
  so dead session stage directories are not swept (`narwhal_host` `lifecycle.rs`); an
  unreadable `.3dm` crashes in `hostdoc.cpp`'s `log_string` on a null `ON_String::Array()`.
* Signing and notarization (only ad-hoc signatures). This script does not make an app bundle or disk image; universal (fat)
  binaries, byte-identical rebuilds across build directories, and the darwin libm last-bits
  differences from glibc that some frozen goldens are sensitive to. The script publishes nothing.
