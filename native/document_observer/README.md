# Native document observer — openNURBS SDK boundary

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](../../docs/technical-reference.md).

A read-only openNURBS bridge for the persistent Rust application core. Rust owns
membership/order, name/display associations, dirty marks, immutable snapshot plans and
restore differences; this crate only observes a document and returns canonical bytes.
No geometry, recipe, file or history is modified, and no second Undo history exists.

The CPython extension (`_narwhal_document_observer`, its pybind11 conduit, lifetime
leases, `test_compact_host.py`, the `observer-shim`/`observer-qualify` tools and the
`python-parity` feature) served only the retired desktop host and was removed. The
native host and the Rust tests use the C ABI below directly.

## Plain observer ABI v1

The Cargo library exports `nwo_abi_version`, `nwo_observe_v1`,
`nwo_observe_with_hash_v1`, `nwo_last_error_v1` and `nwo_free_v1` as a cdylib/staticlib;
`observer_abi.h` declares the versioned request and Rust-owned output. Kind 1 consumes
complete `.3dm` bytes; kind 2 borrows a **trusted, quiescent, ABI-matched** `ONX_Model`
for the duration of the call (never an untrusted wire-address format). Rust checks the
request prefix/version, lengths, deadline and file signature before the SDK; SDK
exceptions and Rust unwinds become errors and leave the output empty. The file reader
requires a complete end marker and clean archive CRCs rather than accepting openNURBS
recovery of truncated archives.

`nwo_observe_with_hash_v1` accepts a borrowed, versioned `NwoHashProvider`; no provider,
document, cancellation context or output pointer is retained. Named SDK refusals cross
the boundary through `nwo_last_error_v1`, a thread-local message valid until the next
observation on that thread. Cancellation is an optional callback.

The output is the compact `NWWIT01` witness decoded by
`narwhal_application_core::observation`: canonical IDs, names and exact SHA-256
comparison witnesses of each object's geometry and attributes. Witnesses certify
equality only; they are not importable archives and must never be reconstructed as a
shape. Each source object is privately duplicated before serialization, and only the
chunk CRC fields and userdata copy counters the SDK writes are normalized.

C++ (`observer.cpp`, included by `native_sdk.cpp`) remains only because openNURBS
archive and duplication methods are virtual SDK C++ APIs.

## Build and test

Build inputs are explicit: `NARWHAL_OBSERVER_SDK` is the pinned rhino3dm 8.35.0 source
tree (SHA256 `8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a`) and
`NARWHAL_OBSERVER_PIC` its PIC openNURBS archive directory. The build neither downloads
nor rebuilds either; `observer-gate` (`tests/`) fetches, hash-verifies and builds them
outside the checkout and regenerates the compact witness proof (the Rust final-byte
oracle, `model_bounds` and the >128 MiB native fixture document).

```
cargo test --offline --locked --manifest-path native/document_observer/Cargo.toml
cargo test --offline --locked --manifest-path native/document_observer/tests/Cargo.toml
```

The library tests run the exact-cylinder fixture, 100,000 malformed inputs, every
fixture truncation, request validation, wrong-version admission, provider and
cancellation refusals, and a source check that no CPython glue returns.

Native clients admit `narwhal_startup::admission::DOCUMENT_OBSERVER`, using
`NARWHAL_DOCUMENT_OBSERVER_CORE` or its packaged/development slot; a missing export or
ABI mismatch is refused by name. Windows qualification is not claimed.
