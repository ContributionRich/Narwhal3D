# Native contributor SDK (`narwhal_host_sdk`, #235)

Safe Rust contributor SDK facade, minimal buildable extension example, and
offline fake-host conformance harness built over the version-1 C host ABI
published in [`native/host_core/include/host_core.h`](../host_core/include/host_core.h).

## Scope and explicit non-claims

- **Published contract only:** Wraps only the version-1 C host ABI currently
  published in `native/host_core` (sessions, generic event objects, callback
  registration and synchronous dispatch, cooperative bounded scalar task
  scheduling, typed document/window lifetime scopes, and coalesced redraw
  notifications).
- **Not an unrestricted plugin API:** This crate does **not** advertise or
  invent a stable unrestricted Blender plugin API.
- **No Blender internals:** No Blender headers, DNA/RNA pointers, Python
  runtime, or dynamic library unloading are exposed or assumed.
- **No geometry, document-edit, or Undo authority:** `DocumentHandle` and
  `WindowHandle` are process-local lifetime tokens only. Exact OCCT/openNURBS
  geometry, construction recipes, and single-history Undo remain authoritative
  in Narwhal 3D's core modules.
- **No duplicate engines:** Does not duplicate `native/ui_core` or
  `native/command_core`.

## Clean-clone setup (no owner VM or credentials required)

Only the pinned Rust toolchain (`1.95.0` with `rustfmt` and `clippy`) is needed
to build, format-check, lint, test, and run the example offline. `narwhal_host_sdk`
has zero external crates.io dependencies (it depends only on `../host_core`).

```sh
cargo +1.95.0 fmt --manifest-path native/host_sdk/Cargo.toml --check
cargo +1.95.0 clippy --manifest-path native/host_sdk/Cargo.toml --all-targets --offline --locked -- -D warnings
cargo +1.95.0 test --manifest-path native/host_sdk/Cargo.toml --offline --locked
cargo +1.95.0 run --manifest-path native/host_sdk/Cargo.toml --example minimal_extension --offline --locked
```

## Narrow module ownership

Contributors porting a bounded slice own only their extension crate/module and
its conformance tests; they do not need to modify `native/host_core` or Blender
C++ host shims for offline development:

| Module | Responsibility |
| --- | --- |
| `src/abi.rs` | Exact version-1 `host_core` C ABI types, `SdkError` status mapping, `HostBackend` trait, `HostCoreBackend`, and `AbsentRuntimeBackend`. |
| `src/input.rs` | Deterministic, lossless `NormalizedInput` scalar codec over `Event { kind, payload }` (rejecting reserved `kind == 0` and invalid flags). |
| `src/facade.rs` | Safe `HostSession` and `CallbackRegistration` with panic-free `catch_unwind` FFI trampolines and nonblocking `BUSY` drain-fence safety. |
| `src/fake_host.rs` | Isolated `FakeHost` with `FaultPolicy` fault injection, `TraceOp` teardown-order tracing, and reusable `run_conformance_suite`. |
| `examples/minimal_extension.rs` | Buildable end-to-end extension exercising registration, normalized input, scheduled ticks, typed document/window scopes, coalesced redraws, and ordered teardown against `HostCoreBackend`. |
| `tests/conformance.rs` | Offline conformance suite executed against both `FakeHost` and `HostCoreBackend`, plus absent-runtime, capacity, `BUSY` retry, and codec tests. |

## Offline scaffold vs. actual-host activation

- **Offline scaffold (qualified here):** `FakeHost` and `HostCoreBackend` tests
  and `examples/minimal_extension` verify the portable Rust/C ABI contract,
  error handling, panic-free FFI boundaries, and teardown invariants without a
  patched Blender binary.
- **Actual-host activation (separate platform gate):** Running an extension
  inside the rebuilt patched Linux Blender GUI host requires the Linux host
  build environment (`NARWHAL_HOST_CORE_BLENDER`) and is tracked separately
  from offline portable SDK conformance.
