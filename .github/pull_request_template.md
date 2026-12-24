## Summary

<!-- What does this change do, and which issue does it close or refer to? -->

Closes #

## Checklist

- [ ] The change targets the **native host only** (`native/narwhal_host` and the Rust crates under `native/`).
- [ ] It adds **no new Python or Blender-host code** (changes to `narwhal3d/`, `blender_patches/` or Blender-backed `spike/` suites only remove code or keep an existing check passing).
- [ ] New behaviour has **Rust tests** (`cargo +1.95.0 test --manifest-path native/<crate>/Cargo.toml`).
- [ ] **Mutation red/green:** I broke the behaviour on purpose, saw the new test fail, and restored it to green. What I broke:
- [ ] **Geometry stays exact:** no curved surface becomes flat facets, and no tessellation is saved, measured or exported as the geometry (mesh commands excepted).
- [ ] Nothing unimplemented looks implemented; one user action is one Undo step.
- [ ] Public text names no local paths, private material or the commercial product this project is modeled on.

## Tests run

<!-- Commands you ran and their results. Say which platform or host checks you could not run. -->
