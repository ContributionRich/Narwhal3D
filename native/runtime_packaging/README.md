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
  `native/host_core/include/host_core.h`, and `verify-source` runs a handshake with
  the `narwhal_host_core` this tool links. That checks the source, not a runtime.
- **Installed runtime exports**: install, upgrade and `qualify` read the runtime
  file's own ELF dynamic symbol table and refuse it unless it defines and exports
  the 14 entry points in `REQUIRED_RUNTIME_EXPORTS`.
- **Installed runtime launch**: `launch` qualifies the install, then starts the
  installed executable and calls `nh_scene_publish_mesh` in that process to confirm
  its ABI version. A candidate holds the executable only, so its libraries, Python
  and scripts come from the build's runtime tree (`--runtime-tree`).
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
- The launch needs Linux and a runtime built from these sources:
  `NARWHAL_RUNTIME_TREE=<tree> cargo test -- --ignored` installs `<tree>/blender`
  in a temporary prefix and launches it. A live GUI check is a separate step.
