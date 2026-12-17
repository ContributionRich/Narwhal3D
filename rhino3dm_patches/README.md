# Narwhal 3D rhino3dm build (8.35.0 + read-only document snapshot)

Owner decision (2026-12-04): the opt-in native document mirror reads live document state
through a SUPPORTED boundary: our own rhino3dm build that exports a read-only snapshot
function, built and qualified like the patched Blender. rhino3dm stays the document
authority; the mirror stays opt-in.

## `document_snapshot.patch` — one added translation unit

Adds `src/bindings/bnd_narwhal_snapshot.cpp` (165 lines, including the format
documentation). CMake already globs `bindings/*.cpp`, so **no upstream line changes**. It
exports exactly one new dynamic symbol (MEASURED: 1885 vs 1884 defined dynamic symbols):

```
int narwhal_rhino3dm_document_snapshot_v1(PyObject* file3dm,
        int (*sink)(void* ctx, const unsigned char* bytes, size_t size), void* ctx);
```

It serializes properties (revision history as it is), settings, the document user-string
lists and the RDK document XML with const writers, and never calls `ONX_Model::Write`,
`UpdateRDKUserData` or `NewRevision` (the save path, which mutates a never-saved document).
The format and the error codes are documented in the file; the consumer is
`native/document_mirror` (Rust admits the framing in `src/snapshot.rs`).

## Build — `build_rhino3dm.sh`

Reproduces the PyPI `rhino3dm-8.35.0-cp313-cp313-manylinux_2_28_x86_64` wheel's toolchain,
all MEASURED from the wheel itself:

| input | value |
|---|---|
| source | hash-pinned sdist `8315ec0c…4b7ec81a` |
| image | `quay.io/pypa/manylinux_2_28_x86_64@sha256:1e7b8460…` (same pin as `scripts/build_linux_native.py`), `--network=none` |
| compiler | GCC 14.2.1 20250110 (Red Hat 14.2.1-11), binutils strip 2.41 |
| configuration | setup.py's **debug** path: CMake `Debug` (`-g`, i.e. `-O0`, no `NDEBUG`, no LTO) then `strip --strip-unneeded` |
| paths | checkout mounted at `/__w/rhino3dm/rhino3dm`, Python prefix presented as `/opt/_internal/cpython-3.13.15` (embedded `__FILE__` strings) |
| date | `SOURCE_DATE_EPOCH=1789473600`: openNURBS writes `__DATE__` ("compiled on Sep 15 2026") into every 3dm start section |

A Release (`-O3 -flto`) build is NOT equivalent (9.5 MB vs 20.6 MB; different code).

Output, outside the project: `$OUT/site/rhino3dm/` (the importable package), a reproducible
wheel `rhino3dm-8.35.0-cp313-cp313-linux_x86_64.whl` (upstream METADATA unchanged) and
`$OUT/build.json` (input/output hashes). `--keep-build` keeps the tree for `--rebuild`.

## Equivalence and qualification

* `compare_loaded.sh WHEEL.so BUILD.so`: every PT_LOAD segment byte for byte (only the GNU
  build-id note and the ELF header's section-table fields masked). MEASURED for the
  unpatched build: all four segments **identical** to the installed wheel; the executable
  segment's SHA-256 is the wheel's (`fb1c3886…`). The only file differences are unmapped
  annotation sections (`.annobin.notes`/`.gnu.build.attributes` from the image's annobin
  version) and the build-id derived from them.
* `mutate.sh`: four compiled patch mutants (entry point calls the save path; drops document
  strings; drops the RDK XML; writes default settings) must each turn a named mirror parity
  test assertion-RED; the restored module must be byte-identical to the original build.
* The stock wheel is refused by name by the mirror (`test_stock_host_is_refused_by_name`).

## Local built-wheel source contract (Linux only; no runtime switch)

`snapshot-package`, a Rust binary in `native/source_tools`, implements the local
source contract. It uses the existing serde_json/sha2 dependencies, external
`unzip`/`nm`, and the selected CPython interpreter's pip and import machinery.
Python is only unavoidable interpreter/package-manager integration; admission,
byte comparisons, receipts and producer tests are Rust.

Source selection is explicit; neither fetch nor bootstrap silently substitutes
stock when a patched build is missing:

- `--sdk-source stock`: the original PyPI artifact in
  `packaging/linux-x86_64.lock.json`, explicitly labeled unpatched baseline.
  Wheel `783db09d…`, module `d5fed444…`, snapshot export **absent**.
- `--sdk-source snapshot --sdk-build /absolute/build/directory`: the local wheel
  and `build.json`, with independent reviewed pins in
  `packaging/linux-x86_64-snapshot-sdk.json`. No URL or fallback. Wheel
  `fdc2e992…`, module `6a6f8e6d…`, snapshot export **required**.

The current snapshot pin records a newly built **schema-2** receipt, independently
reviewed against a freshly extracted hash-pinned sdist plus the exact patch:
**5,919 source inputs**, aggregate
`5944442af56c2ba26adf9052ff1087f913fb6428d41defc625d430d6a62f7772`.
Receipt SHA-256:
`5958200bf8fdd9a6ccd79b4eac3a7f3793414a726878095a9ab466918226eb13`.
The two-job fresh build reproduced the existing wheel/module bytes exactly.
The old compiled SDK tree was absent; no unverifiable cache was adopted.

**No legacy opt-in is needed or accepted for this schema-2 source.** Historical
schema-1 receipts remain unchanged and are no longer admitted by the current
pins, even with an opt-in. A changed receipt is never auto-enrolled. Schema-2
admission checks distinct patch/C++ identities, the independently reviewed source
aggregate and count, and the sorted inventory's internal digest, in addition to
the exact reviewed receipt digest. Hashes are identity checks, not signatures,
compiler proofs, runtime/ABI or release qualification. The current build has
exactly the stock export set plus `narwhal_rhino3dm_document_snapshot_v1`.

Examples, from the source checkout (commands do not select an installed runtime):

```sh
scripts/source_tools.sh fetch-locked --offline --sdk-source stock rhino3dm
scripts/source_tools.sh fetch-locked --offline --sdk-source snapshot \
  --sdk-build /absolute/build/directory rhino3dm
cargo run --offline --manifest-path native/source_tools/Cargo.toml \
  --bin snapshot-package -- check /absolute/build/directory
# Install only into a fresh disposable prefix; PYTHON is CPython 3.13 with pip.
cargo run --offline --manifest-path native/source_tools/Cargo.toml \
  --bin snapshot-package -- install /absolute/build/directory \
  /absolute/disposable/site-packages /absolute/path/to/python3.13
```

`check`, `install`, `verify` operate on snapshot sources. Suffix `-stock` selects
the stock wheel cache instead of a local build directory. Install refuses an
existing rhino3dm package, uses pip `--no-index --no-deps --no-compile
--force-reinstall --target`, then verifies package bytes, module hash, defined
export, actual CPython import location and distribution version. Only then does
it write `.narwhal-sdk-source.json`; verify rejects missing/drifted snapshot
receipts. Existing stock baselines can be byte-verified without this newer
receipt. Install failures may leave a **disposable** prefix; they never emit a
success receipt. There is deliberately no in-place installed-runtime switch.

`scripts/bootstrap_dev_linux.sh` requires the same explicit source selection
and invokes this real installer for a fresh development runtime. Its runtime
marker records the **selected** wheel/module/receipt, not the stock artifact
when snapshot was selected. `scripts/source_tools.sh linux-release assemble` requires an
explicit stock source/cache and verifies installed baseline bytes; snapshot
release assembly remains refused pending independent qualification. It does
not install a wheel or qualify the patched runtime.

The snapshot source contract is Linux x86_64 / CPython 3.13 only. Windows
locks remain stock and **are not qualified for the snapshot SDK**. Future
ports need native builds, independently reviewed wheel/module/source receipts,
export and ABI qualification; a Linux pin must never be copied into their locks.
Observer/adapter host pin changes and authority-transfer qualification remain
separate work (below). The mirror stays opt-in.

Focused Rust tests, including real pip producer integration on disposable prefixes:

```sh
cargo test --offline --manifest-path native/source_tools/Cargo.toml --bin snapshot-package
SNAPSHOT_PACKAGE_PYTHON=/absolute/path/to/python3.13 \
SNAPSHOT_PACKAGE_BUILD=/absolute/build/directory \
SNAPSHOT_PACKAGE_STOCK=/absolute/stock/wheel/cache \
cargo test --offline --manifest-path native/source_tools/Cargo.toml \
  --bin snapshot-package -- --include-ignored
```

## Re-pin (what a rebuilt module changes)

The module's file hash changes even for the unpatched build (annotation sections), so every
file-hash pin of the host must move together, with fresh qualification:

| where | what |
|---|---|
| `narwhal3d/native_document_observer.py` `_HOSTS` (+ comment) | mandatory observer: refuses any other host |
| `artifacts/document-observer/<tag>/build.json` | `host.sha256` and `master_lifetime.host_sha256`: re-run `observer-qualify --mutations --stage-dev` and `observer-qualify-lifetime --stage-dev` against the new host |
| `native/document_observer/tests/src/staging.rs` `HOST_*` | release staging of the observer |
| `narwhal3d/native_document_adapter.py` `_HOSTS` | adapter loader |
| `narwhal3d/native_document_mirror.py` `_HOSTS` | done here (patched build only) |
| `spike/test_document_registry_observer_loader.py`, `native/document_observer/tests/tests/package_contracts.rs` | literal host pins in tests |
| `native/document_observer/README.md`, `native/document_adapter/README.md` | documented pins |
| `packaging/linux-x86_64-snapshot-sdk.json`, `native/source_tools/src/fetch_locked.rs`, `scripts/bootstrap_dev_linux.sh` | separate explicit built SDK source; stock baseline lock stays stock |

`model.SDK_ORIGINALS` (the adapter's captured rhino3dm callables) is a Python-level table and
does not change. The adapter and observer compile against the sdist headers, not the host
binary; the added translation unit changes no type layout. MEASURED against the patched
host: adapter contracts (25 tests + 3 fault builds), observer witness parity in the mirror
suite, and observer qualification with its compiled mutations.

### Source provenance schema 2

`narwhal-rhino3dm-build-2` keeps `patch_sha256` as the actual patch-file
SHA-256 on both fresh and incremental builds. It never means a C++ digest.
The nested `source_provenance` object (`narwhal-rhino3dm-source-2`) records:

- `patch_sha256`: patch bytes, or null for stock builds;
- `effective_snapshot_cpp_sha256`: effective snapshot C++ bytes, or null if absent;
- `effective_source_files`: sorted path/SHA-256 pairs for every regular file under
  `src/` plus present root setup.py, setup.cfg, pyproject.toml and CMakeLists.txt;
- `effective_source_sha256`: SHA-256 of compact JSON serialization of those pairs.

This is a content inventory, not a signature or proof of a compiler's behavior.
Symlinks and special files under src are refused. Build outputs outside src are
excluded. The inventory is checked again after compilation. Incremental rebuilds
require schema-2 source provenance, check the unchanged patch digest, and record
changed effective sources (including intentional mutation fixtures). They do not
reinterpret or silently upgrade ambiguous schema-1 receipts. Use a new output
path for a fresh build instead of overwriting historical evidence. A stock
incremental rebuild must again specify `--stock`.

Focused offline qualification (no SDK compilation or installation):

```sh
cargo test --offline --manifest-path native/source_tools/Cargo.toml --bin snapshot-provenance
```

The `snapshot-provenance` Rust binary accepts `capture|rebuild|verify PATCH|- TREE RECORD`.
`rebuild` validates only patch identity before recapturing changed source; `verify`
requires all recorded content to match. Neither mode establishes trust in a
co-modified manifest and input, nor qualifies packaging, runtime ABI or Windows.
