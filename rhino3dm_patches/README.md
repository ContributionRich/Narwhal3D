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

## `reader/*.patch`: checks for damaged .3dm files (#1267)

These patches change upstream lines of the openNURBS reader. They are not part of the module
above: `native/narwhal_host/cpp/opennurbs_link.rs`, which both openNURBS glue crates
(`native/host_document`, `native/narwhal_host`) include in their build script, applies them in
file-name order to copies of the pinned sources, compiles the changed files, and replaces
those objects in a private copy of the prebuilt openNURBS library. Neither the source tree nor
the prebuilt library is modified, and no rebuild of that library is needed. A patch that does
not apply exactly, or a source file without exactly one object in the library, stops the
build. The `patch` program is needed on the build machine.

| patch | content |
|---|---|
| `01-read-bounds.patch` | an element count or buffer size from the file is refused when the rest of the chunk (or of the archive) is too short for it, before memory is allocated |
| `02-brep-indices.patch` | a brep with a topology index outside its arrays is refused |
| `03-mesh-indices.patch` | a mesh with a face or ngon index outside its arrays is refused |
| `04-nesting-depth.patch` | nested objects (limit 64) and nested XML nodes (limit 256) are refused beyond a fixed depth: each level is a recursive call |
| `05-damaged-tables.patch` | a table record that cannot be read is a refused file; the stock reader dropped that record and the rest of the table and reported success |

The reproducers and their tests are in `native/host_document/tests/data/fuzz` and
`native/host_document/tests/fuzz_regressions.rs`.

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

## Local built-wheel source contract (retired)

The `snapshot-package` installer, its pins file `packaging/linux-x86_64-snapshot-sdk.json`
and the `fetch-locked --sdk-source/--sdk-build` options installed a built rhino3dm
wheel into the Blender runtime's CPython. Both the runtime and the interpreter are gone
(the application is the native host and links openNURBS directly), so they were
deleted with that feature; the release lock no longer carries the rhino3dm wheel.
The snapshot patch itself (`test_snapshot_recovery.rs`, the C++ tests) is unaffected.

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
