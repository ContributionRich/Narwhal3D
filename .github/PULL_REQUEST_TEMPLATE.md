## Summary

Describe the user-visible behavior and keep the pull request focused.

Refs # (use Closes only if the whole issue is resolved)

## Claimed scope and readiness

- Issue/claim and implemented symbol slices:
- Type: implementation / qualification / behavior specification / retirement
- Completed behavior versus follow-ups and deliberately unsupported cases:
- New host glue API constraint (if any); Rust retirement whole-repository byte delta (if applicable):

A focused draft with real completed work and an explicit unavailable host/platform gate is welcome. Do not claim a specification or offline fixture is shipped/live-provider-qualified. A routine maintainer reply is not required before working on an unclaimed ready issue.

## Checklist

- [ ] The change targets the **native host only** (`native/narwhal_host` and the Rust crates under `native/`).
- [ ] It adds **no new Python or Blender-host code** (changes to `narwhal3d/`, `blender_patches/` or Blender-backed `spike/` suites only remove code or keep an existing check passing).
- [ ] New behaviour has **Rust tests** (`cargo +1.95.0 test --manifest-path native/<crate>/Cargo.toml`).
- [ ] **Mutation red/green:** I broke the behaviour on purpose, saw the new test fail, and restored it to green. What I broke:
- [ ] **Geometry stays exact:** no curved surface becomes flat facets, and no tessellation is saved, measured or exported as the geometry (mesh commands excepted).
- [ ] Nothing unimplemented looks implemented; one user action is one Undo step.
- [ ] Public text names no local paths, private material or the commercial product this project is modeled on.

## Validation

- [ ] Added or updated focused tests
- [ ] Deliberately broke the new behavior and observed the focused test fail
- [ ] Restored the implementation and observed the focused test pass
- [ ] Ran the relevant broader test or UI gate
- [ ] Ran `git diff --check`

## Impact review

- [ ] New computation/parsing/state policy and computational test engines are Rust, not Python
- [ ] Any new Python is necessary host/UI/ctypes integration, with the concrete API reason explained
- [ ] Replaced Python is retired only after independent parity, error, mutation, performance and platform qualification; no silent fallback/replay
- [ ] A new or activated native replacement either removes its Python twin or adds a `twin` entry with a linked issue to `native/source_tools/src/python_retirement.json` ([process](../docs/PYTHON_RETIREMENT.md))
- [ ] Changed native ABI callers use matching qualified libraries and package inputs
- [ ] Unsupported behavior remains explicit and does not silently fall back
- [ ] Manufacturing geometry remains exact; viewport tessellation is display-only
- [ ] Save/reopen and Undo/Redo behavior are covered when document state changes
- [ ] UI changes include keyboard, focus, scaling, overflow, and accessibility consideration
- [ ] Platform or packaging effects are documented
- [ ] No private data, secrets, unauthorized assets, generated evidence, or unreviewed dependencies are included
- [ ] Documentation and `CHANGELOG.md` are updated when appropriate

## Tests run

<!-- Commands you ran and their results. Say which platform or host checks you could not run. -->

## Screenshots or reports

Attach only privacy-reviewed, redistributable evidence.
