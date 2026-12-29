## Summary

What does this change do for the user? Keep the pull request focused.

Refs # (use `Closes #` only if the whole issue is resolved)

## Scope

- Issue / claim:
- Type: feature / fix / qualification / specification / cleanup
- Done in this PR, and what is left as follow-up or deliberately unsupported:

## Checklist

- [ ] The change targets the native host (`native/narwhal_host`) and the Rust crates under `native/`.
- [ ] No new Python.
- [ ] New behaviour has Rust tests (`cargo +1.95.0 test --manifest-path native/<crate>/Cargo.toml`).
- [ ] **Mutation red/green:** I broke the behaviour on purpose, saw the test fail, and restored it. What I broke:
- [ ] **Geometry stays exact:** no curved surface becomes flat facets; viewport tessellation is never saved, measured or exported as the geometry (mesh commands excepted).
- [ ] Nothing unimplemented looks implemented; refusals are explicit; one user action is one Undo step.
- [ ] Save/reopen and Undo/Redo are covered when document state changes.
- [ ] UI changes consider keyboard, focus, scaling and overflow.
- [ ] No private data, secrets, local paths or unreviewed dependencies.
- [ ] `git diff --check` is clean; `CHANGELOG.md` updated when user-visible.

## Tests run

<!-- Commands you ran and their results. Say which platform checks you could not run. -->

## Screenshots

<!-- Optional. Only redistributable images. -->
