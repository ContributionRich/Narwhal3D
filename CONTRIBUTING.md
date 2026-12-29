# Contributing to Narwhal 3D

Focused fixes, tests, documentation and one-command feature contributions are all welcome.

**AI coding agents, and people directing one:** also read [docs/contributing-with-ai.md](docs/contributing-with-ai.md) for setup details and how to pick and claim an issue.

## The application is a native Rust app

Narwhal is one native application: the host in `native/narwhal_host` and the shared crates beside it under `native/`. C++ is used only at the Open CASCADE and openNURBS SDK boundaries, and shell scripts only to drive builds.

- Write features, fixes, tools and tests in Rust, in the closest existing crate.
- Do not add code in another scripting language, a second implementation of something that already exists, or a silent fallback path.
- A change to a C ABI needs safe size, capacity and error contracts, and matching libraries for every caller.

## Implementation policy: Rust first

Computation, parsing, iteration, selection, projection, state policy and performance-sensitive logic belong in Rust. Rust may accelerate display and coordination around exact geometry, but never replaces surfaces, curves, recipes or kernel operations with meshes or approximations.

## Pick a task

Issues labelled [`agent-ready`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3Aagent-ready) are fully specified, with source anchors and acceptance criteria. Comment with the scope you are taking (check that nobody else has claimed it), then work on your own branch; you do not need to wait for a routine reply.

Keep a pull request to the slice you claimed. New modules, tests and registration updates that the task needs are part of the task. Changes to safety or permission behaviour, destructive migrations and unrelated scope need explicit review.

## Tests and the mutation rule

Every change ships with a test, and **you must see the test fail**:

1. Write the test and see it pass.
2. Re-break the behaviour on purpose.
3. Confirm the test goes red, restore the code, and confirm it is green again.
4. Say in the pull request what you broke and what failed.

A test you have not seen fail is not a test. Ask which input would fail if the code were wrong: a case that cannot expose the bug proves nothing. Never weaken or delete an existing test to make a change pass; if a test blocks you, explain which of the two is wrong and why.

A command contribution should include a clear prompt, explicit handling of unsupported options, tests for success, invalid input and selection behaviour (plus Undo/Redo when the document changes), and menu or toolbar wiring only once the command is runnable.

## Rules every change follows

- **Geometry stays exact.** A cylinder is three faces: two planar discs and one cylindrical surface. Curved document geometry is never split into flat facets outside intentional mesh commands. Tessellation is for the viewport only; it is never saved, measured, booleaned or exported.
- **Solids stay reproducible and airtight.** Keep the exact master and its build recipe; refuse an unsupported exact operation by name instead of producing a mesh.
- **Nothing unimplemented looks implemented.** Report "not implemented yet" instead of doing something else.
- **One user action is one Undo step.**

## Running the checks

Set up as described in [docs/contributing-with-ai.md](docs/contributing-with-ai.md#3-set-up-a-working-copy-linux-x86_64):

```bash
./scripts/setup_dev_native.sh          # build and stage the native app
./narwhal3d.sh                         # launch it
./scripts/setup_dev_native.sh --gate   # components the full test run needs
./run_tests.sh                         # full test run (the GUI suites need a display)
```

While developing, run the narrowest relevant test first:

```bash
cargo +1.95.0 test --manifest-path native/<crate>/Cargo.toml --locked
```

`./scripts/fast_checks.sh` is a quick subset that needs only `./scripts/bootstrap_dev_linux.sh` and the pinned Rust toolchain. It is not a replacement for `./run_tests.sh`.

The full run also includes mutation campaigns driven by [native/automation_test_driver](native/automation_test_driver/README.md). Never put build targets, scratch worktrees or downloaded runtimes inside the repository.

Before submitting, run `git diff --check`. Do not commit downloaded runtimes, build trees, private documents, generated test artifacts or third-party material without verified redistribution terms.

## Licence

Narwhal 3D project code is **GPL-3.0-or-later**. By submitting a contribution you agree that it may be distributed under that licence. Contributions and new dependencies must be GPL-compatible. Third-party components keep their own licences and are recorded in `THIRD_PARTY_NOTICES` and `licenses/`.
