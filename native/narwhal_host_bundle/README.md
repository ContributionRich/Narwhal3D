# Linux exact native-host development bundle

Dependency-free Rust xtask + checker. **Development use only, trusted local ELF
inputs only.** No application sources, document geometry or shared build products
are edited. Requires Linux x86-64, Rust, `/usr/bin/{ldd,readelf,sha256sum,env}`.
No Python, network, display, GPU or `patchelf` is needed for these checks.

Run from your own checkout, under the current resource wrapper:

```sh
systemd-run --user --scope --slice=nw-cap.slice -q nice -n 19 env CARGO_BUILD_JOBS=4 \
  cargo run --offline --manifest-path native/narwhal_host_bundle/Cargo.toml -- \
  bundle /absolute/narwhal-host /absolute/libnarwhal_geometry_core.so \
  /absolute/cadquery_ocp_novtk.libs /absolute/new-bundle
```

The output directory and its sibling `new-bundle.inputs` must not exist. Failure
leaves diagnostics/partial files for inspection; it never overwrites a previous
bundle. The parent must exist. The sibling stores unmodified, read-only copied
ELFs; SHA-256 is checked before/after copying and before patching. The actual
input bytes are the provenance, **not** the moving source checkout revision.
`INPUTS.tsv` identifies those bytes and local input paths. It is private evidence,
not publication metadata. File hashes detect corruption, not malicious manifest
replacement or substitution of a trusted input.

Output:

- `bin/narwhal-host`, `bin/narwhal-host-bundle` (standalone checker/xtask)
- `lib/libnarwhal_geometry_core.so`, C++ runtime and utility closure
- `lib/occt/`: recursive OCCT + repaired wheel-library closure, exact SONAMEs
- `SHA256SUMS.tsv`, `INPUTS.tsv`, `ABI-VERSIONS.txt`, `BOUNDARY.txt`

Only glibc/loader components are allowed outside the packaged **ELF NEEDED**
closure. Window/GPU libraries that are in that closure are copied; additional
`dlopen` libraries, GPU ICDs/drivers, window servers, fonts, portals and other
platform resources remain host responsibilities. No driver/backend qualification
is implied. Existing openNURBS is static; reader/write capability is not inferred
or tested here.

RUNPATH is per ELF, never a global runtime `LD_LIBRARY_PATH`:

| location | RUNPATH |
|---|---|
| `bin/*` | `$ORIGIN/../lib:$ORIGIN/../lib/occt` |
| `lib/*` | `$ORIGIN/occt:$ORIGIN` |
| `lib/occt/*` | `$ORIGIN:$ORIGIN/..` |

The checker rejects hash/inventory mismatch, symlinks, duplicate basenames,
incorrect RUNPATH/RPATH and any non-baseline dependency resolved outside its
packaged path. It audits **every** packaged ELF independently, including indirect
libraries. Tool environments are cleared. The real host runs through `env -i`
with a deliberately unknown option, requiring its named exit-1 refusal **before**
window creation. This proves loader/argument-parser startup, not application
function, exact geometry, rendering, or save/reopen.

```sh
systemd-run --user --scope --slice=nw-cap.slice -q nice -n 19 env CARGO_BUILD_JOBS=4 \
  /absolute/new-bundle/bin/narwhal-host-bundle check /absolute/new-bundle
systemd-run --user --scope --slice=nw-cap.slice -q nice -n 19 env CARGO_BUILD_JOBS=4 \
  /absolute/new-bundle/bin/narwhal-host-bundle witness /absolute/new-bundle
```

`witness` makes a private relocated copy with spaces in its path. It removes the
geometry core and transitive `libTKService` in turn, requires both checker RED and
actual clean-loader missing-library RED, restores, and requires GREEN. Originals
are untouched; successful scratch copies are removed. Failed scratch work is
retained for diagnosis (removed libraries are restored before assertions).

## ABI and ELF patching limitations

The measured input host requires **GLIBC_2.44** and **CXXABI_1.3.15**. Bundling does
not lower that floor. `ABI-VERSIONS.txt` records the actual packaged requirements.
Host libc/loader are deliberately not copied. The baseline is the current local
system, not an older-distribution support claim. No release licence audit or
notices assembly is provided; do not redistribute this as a release package.

The narrow ELF64 patcher exists because no `patchelf` was available. It appends a
non-executable RW LOAD (repurposing one PT_NOTE, never PT_GNU_PROPERTY), copies the
dynamic string/dynamic tables, replaces RPATH/RUNPATH, updates program/section
views, and keeps original code/data LOAD bytes and BSS mappings intact. It refuses
unsupported architecture/layouts. Existing note sections/build IDs remain file
metadata, but that note segment is no longer exposed as PT_NOTE. Relocated dynamic
metadata is **outside original RELRO coverage**. This tradeoff is explicit and
acceptable only for this local dev bundle; use a qualified linker/packager for
release hardening. It is not an untrusted ELF parser.

## Focused validation

`cargo test --offline`, `cargo fmt -- --check`, and
`cargo clippy --offline --all-targets -- -D warnings` (all through the wrapper).
Tests cover ELF rejection, missing-note refusal, preserving original mapped
bytes, real patched ELF execution, readelf RUNPATH, paths with spaces, dependency
parsing and the narrow system boundary. Changing RUNPATH to RPATH must make the
real-ELF regression RED. The executable `witness` is the actual input-dependent
missing-library mutation qualification, separate from the small unit suite.
