# Native document mirror — Rust policy and openNURBS record producer

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](../../docs/technical-reference.md).

`src/lib.rs` (Rust) owns NWMRC01 record parsing, SHA-256 semantic digests, compares, the
publication plan, the per-id digest cache, the uncarried-table policy and base64. The
application core uses `narwhal_document_mirror::compare` and `group_restore` directly
(`default-features = false`). Geometry is an exact openNURBS archive throughout: nothing
is tessellated, approximated or reconstructed.

The CPython extension (`_narwhal_document_mirror`: the live rhino3dm `File3dm` mirror,
its GIL handling, `build.sh`, the `mirror-shim` tool, the `python-parity` feature and the
`nwm_snapshot_index` C entry point that indexed the patched rhino3dm host's snapshot)
served only the retired desktop host and was removed.

## Modules

* `native_reader` (feature `native-reader`): `nwm_reader_abi_version` and `nwm_read_v1`.
  Input is complete `.3dm` bytes; the native openNURBS reader owns its model within one
  synchronous call and the exact `records` producer in `mirror.cpp` returns the
  transported NWMRC01 bytes, signed zeros included. Errors leave the output empty.
  Native clients admit `narwhal_startup::admission::DOCUMENT_MIRROR` first.
* `snapshot`: admission of NWDSNAP1 document-state snapshots written with CONST SDK
  writers (`document_state_archive.cpp`), never `ONX_Model::Write`, whose save path
  mutates a never-saved document. Exact framing, canonical section order, every
  required section exactly once; anything malformed is refused by name.
* `attribute_records`, `definition_bundle`, `document_state_archive`, `geometry_records`,
  `group_archive`, `group_restore`, `layer_archive`, `material_archive`,
  `owned_mirror_facade`, `render_bundle`, `resource_bundle`, `selected_archive`,
  `table_reference_admission`: bounded C ABIs over exact openNURBS archives, each with
  its SDK glue (`*.cpp`, `include/`) and Rust contract tests (`tests/`).

C++ remains only because the SDK's model and virtual archive methods are C++ APIs.

## Build and test

`native-reader` and the archive tests need explicit `NARWHAL_MIRROR_SDK` (the pinned
rhino3dm 8.35.0 source tree) and `NARWHAL_MIRROR_PIC` (its PIC openNURBS archives, built
by `observer-gate`). Nothing is downloaded or rebuilt.

```
cargo test --offline --locked --manifest-path native/document_mirror/Cargo.toml
cargo test --offline --locked --manifest-path native/document_mirror/Cargo.toml --features native-reader
```

The native-reader tests cover actual document records, signed-zero geometry sensitivity,
a test executable with no Python runtime symbols, wrong-ABI admission, 100,000 malformed
buffers, every truncation of a real SDK-written fixture, and a source check that no
CPython glue returns. Windows qualification is not claimed.
