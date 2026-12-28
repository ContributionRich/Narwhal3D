# Linux native-host bundle: link-time policy

Dependency-free Rust xtask/checker for **trusted local Linux x86-64 inputs**.
Development qualification, not a release/portability/licence attestation. Requires
Rust and `cmake`, C/C++ tools, `readelf`, `ldd`, `sha256sum`, `env`. No network,
Python, Blender, display or GPU is needed for the loader checks.

## Policy

- **Never rewrite our host, geometry core or checker.** Build their origin-relative
  RUNPATH at link time. Reject missing/wrong RUNPATH or dynamic metadata outside
  GNU_RELRO, including the old T23 custom-rewritten owned ELFs.
- Prefer the pinned `vendor/occt-src` source build. Every exact OCCT DSO needs its
  own origin-relative RUNPATH. Default inputs must retain dynamic metadata in
  RELRO. No process-global installed `LD_LIBRARY_PATH` is used.
- **Third-party rewriting is refused by default.** Only the explicit
  `bundle --allow-third-party-rewrite ...` flag enables the old dev fallback.
  Even that flag cannot permit rewriting an owned ELF. This fallback is not the
  preferred source-build/hardening qualification.
- The bundled system `libstdc++`/`libgcc_s` pair is preserved byte-for-byte without
  adding RUNPATH: the checker accepts this narrow exception only when SONAMEs
  match and every non-glibc dependency is a direct executable dependency. It
  verifies the executable's actual clean loader trace resolves the bundled pair,
  rather than confusing a standalone C++-DSO ldd probe with its executable load
  context. **No exact OCCT DSO gets this exception.**

RUNPATH layout:

| ELF location | RUNPATH |
|---|---|
| `bin/*` | `$ORIGIN/../lib:$ORIGIN/../lib/occt` |
| `lib/libnarwhal_geometry_core.so` | `$ORIGIN:$ORIGIN/occt` |
| `lib/occt/*` | `$ORIGIN:$ORIGIN/..` |

The geometry build already emits `$ORIGIN/occt`; the final-target flag adds
`$ORIGIN`. The host flag is final-target only, so dependencies need not be rebuilt
with global Rust flags. Host debug information is removed **at link time** via
`-C strip=debuginfo`; this is still an unoptimized dev host, not a release build.
No document geometry or production source is changed.

## Build and stage (in a private clone)

Every local build/test runs under the current resource wrapper. For example:

```sh
systemd-run --user --scope --slice=nw-cap.slice -q nice -n 19 env CARGO_BUILD_JOBS=4 \
  cargo rustc --offline --locked --manifest-path native/narwhal_host_bundle/Cargo.toml \
  --bin narwhal-host-bundle -- -C strip=debuginfo \
  -C 'link-arg=-Wl,--enable-new-dtags,-rpath,$ORIGIN/../lib:$ORIGIN/../lib/occt,-z,relro,-z,now'
```

Use the resulting `target/debug/narwhal-host-bundle` **directly** for subsequent
commands, under that same wrapper; `cargo run` without the flags would replace it
with a no-RUNPATH build, which bundling intentionally refuses.

```text
configure-occt OCCT_SOURCE PRIVATE_BUILD
build-owned REPO PRIVATE_WORK OCCT_SOURCE OCCT_RUNTIME_LIBS OPENNURBS_SOURCE OPENNURBS_BUILD
bundle HOST GEOMETRY_SO OCCT_RUNTIME_LIBS NEW_DEST
check BUNDLE
witness BUNDLE
report-size BUNDLE
```

`configure-occt` only configures; it never launches an unrestricted full build.
All modules are off, and BUILD_ADDITIONAL_TOOLKITS selects the exact core/host
requirements plus CMake's dependency closure. FreeImage, Freetype, OpenGL, Xlib,
TBB and VTK are disabled. This does not replace analytic geometry with meshes.
Build the private directory with `cmake --build PRIVATE_BUILD --parallel 4`, using
an explicit timeout under the wrapper, checking admission/resources between
bounded runs. No shared source or build directory is modified.

`build-owned` invokes offline/locked `cargo rustc` for the geometry cdylib and
release host (`--release --features exact,dialogs`, the shipped build) with explicit origin
link flags, RELRO/NOW and a private Cargo target.
Native OCCT's `.so`/`.so.8.0`/`.so.8.0.1` aliases would trip current geometry
discovery. The xtask makes a private hash-verified one-name linker view of the
unversioned toolkit files, leaving DT_SONAME intact. The original source-built
SONAME directory is the build-time loader and `-rpath-link` input, **not** an
installed absolute RUNPATH. No production build-script edit is required.
Changed linker-view inputs require a fresh work directory. `SOURCE.txt`,
`BUILD-COMMANDS.txt` and `LINKED-SHA256.tsv` record the build; a failed build removes
any stale success marker. They are local evidence, not public provenance claims.

`bundle` requires a new output and new sibling `NEW_DEST.inputs`. It snapshots
original bytes read-only, verifies hashes before/after copying, and records
whether each input is unchanged or explicitly rewritten. All non-rewritten
outputs are byte-compared with their snapshots. Never overwrite an older bundle.

## Checker and reports

Output includes both binaries, geometry core, exact OCCT/utility/C++ closure,
`INPUTS.tsv`, `ELF-POLICY.tsv`, `ABI-VERSIONS.txt`, `SIZES-AND-NEEDED.tsv`,
`SHA256SUMS.tsv` and `BOUNDARY.txt`. Hashes detect accidental corruption, not
malicious manifest replacement. Local input paths in private manifests must not
be published. Generic input source revision remains UNVERIFIED: a build revision
and clean source plus commands/hashes must be independently matched; never label
a moving source checkout as the binary's latest source by inference.

The checker rejects hash/inventory mismatch, symlinks, duplicate basenames,
incorrect exact-DSO RUNPATH and unapproved external dependency resolution. Each
ELF is checked, with only the documented runtime-pair load-context exception.
The real binary is run via `env -i` with an unknown option, requiring its named
exit-1 refusal before window/GPU initialization.

`witness` copies to a private path containing spaces, removes geometry core then
transitive TKService, requires both checker RED and actual clean-loader RED,
restores and requires GREEN. Originals stay untouched; successful scratch copies
are removed. Removed libraries are restored even if assertions fail.

`report-size` lists the top 15 DSOs and their DT_NEEDED parent, executable bytes,
all direct dependency edges and unreachable candidates. It does **not** mistake
unused application features for removable DT_NEEDED libraries. Both measured
wheel and native closures have zero unreachable DSOs; nothing is arbitrarily
pruned. The native configuration removes the image/font dependency chain by
changing the upstream link graph, not by dropping libraries still needed by it.
See `QUALIFICATION.md` for measured size tables, source and mutation evidence.

## Boundaries

The loader/glibc baseline and GPU/Vulkan/EGL drivers, ICDs, window services,
dlopen-only platform libraries, fonts, portals and data remain host boundaries.
The measured host still requires GLIBC_2.44; CXXABI_1.3.15 requires the bundled
compatible C++ runtime pair. Do not claim older-distribution portability.
openNURBS is statically linked, but loader admission alone does not qualify its
reader/writer. No release licences/notices audit, rendering, T21 depth witness or
full app gate is implied.

The explicit third-party dev fallback retains the old ELF64 rewriter. It
repurposes PT_NOTE (not PT_GNU_PROPERTY), appends a non-executable RW LOAD and
relocates dynamic metadata **outside original RELRO**. This is why it is refused
by default and forbidden for owned ELFs. Use a reviewed release packager rather
than treating that fallback as release hardening.
