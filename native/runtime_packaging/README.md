# Native Runtime Packaging Qualification (#236)

Offline-verifiable, dependency-free Rust contract crate for Linux host-bridge
reproducible build provenance, C ABI symbol-manifest verification, snapshot-SDK
pin enforcement, and isolated installed-candidate lifecycle qualification.

## Scope (bounded first slice for #236)

- **Reproducible source & build provenance**: hashes the exact 46 sorted Linux
  runtime patch and `native/host_core` inputs (`REQUIRED_PATCH_INPUTS`) using
  the same `path\0sha256\n` aggregate digest as `scripts/build_blender_linux.sh`,
  `scripts/assemble_linux_release.py`, and `scripts/verify_linux_release.py`.
- **Host-core ABI & symbol manifest**: verifies every C ABI symbol declared in
  `native/host_core/include/host_core.h` and executes a live statically linked
  `narwhal_host_core` C ABI handshake (`nh_session_create` → `nh_dispatch` →
  `nh_session_destroy`).
- **Snapshot SDK pin enforcement**: validates `packaging/linux-x86_64-snapshot-sdk.json`
  and `.narwhal-sdk-source.json` and refuses forged `runtime_qualified=true`
  claims until Linux runtime smoke qualifies the snapshot SDK.
- **Isolated candidate lifecycle**: installs, qualifies, atomically upgrades
  (with rollback on failure), and cleanly uninstalls strictly inside a
  caller-supplied disposable prefix without touching an owner application or
  published release. Explicitly refuses absent, interrupted, truncated,
  corrupted, dev-runtime-marked, or ABI-mismatched artifacts.

## Platform qualification limits

- Running `cargo test` on Windows verifies the portable Rust provenance,
  canonical serialization, symbol-manifest, ABI handshake, and isolated
  install/upgrade/uninstall/interruption contract tests
  (`windows-offline-contract-only`).
- Full Linux ELF dynamic-section inspection, patched Blender runtime launch,
  and live Linux GUI smoke remain Linux-host qualification steps.
