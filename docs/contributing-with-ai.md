# Contributing with an AI coding assistant

This page is written for **AI coding agents** and for people who want to point one at this
repository. If you are an agent, read it completely before editing anything. Claim a ready issue and
proceed; you do not need to wait for a routine maintainer reply.

## 1. What Narwhal 3D is

Narwhal 3D is free, GPL-licensed CAD for exact curves, surfaces and solids, built for people who
make real, physical objects. It is a native Rust application.

| Piece | Where | Role |
|---|---|---|
| Application | `native/narwhal_host/` | window, viewports, input, commands, printing |
| Commands | `native/command_core/` | command sessions, prompts, options and typed effects |
| Document | `native/host_document/` | objects, layers, exact geometry, Undo, open, save, import, export |
| Exact geometry | `native/geometry_core/` | Open CASCADE (OCCT) operations and recipes |
| AI and MCP | `native/automation_core/`, `native/host_automation/` | typed, reviewed modelling batches |
| Tests | each crate's `tests/` and unit tests, `run_tests.sh` | behaviour suites and the full gate |

The other crates are listed in the [technical reference](technical-reference.md#architecture).
Feature status lives in [`STATUS.md`](../STATUS.md) and [`docs/gaps.md`](gaps.md), the plan in
[`ROADMAP.md`](../ROADMAP.md), and open work in GitHub issues.

## 2. Rules every change must follow

1. **Geometry stays exact.** A cylinder is three faces: two planar circles and one cylindrical
   surface. Never split a curved surface into flat facets, except in intentional mesh commands.
   Tessellation is for the viewport; it must never become saved, measured or exported geometry.
2. **Solids carry a recipe.** A new producer of solids records how it was built, so it rebuilds
   exactly and survives save and reload. Transforms move the exact geometry, not only its display.
3. **Nothing unimplemented may look implemented.** A missing command or option says that it is not
   implemented yet. Never silently do something else.
4. **One user action is one Undo step.**
5. **Every change needs a test, and you must see it fail.** Re-break the behaviour on purpose,
   confirm the test goes red, and restore it.
6. **Never weaken or delete a test to make something pass.** Explain which of the two is wrong.
7. **Write Rust**, in the closest crate under `native/`. Do not add a second implementation or a
   silent fallback path. See [CONTRIBUTING.md](../CONTRIBUTING.md#implementation-policy-rust-first).
8. **Public text rules.** Do not name commercial CAD products (say "the reference CAD application"
   if you must). Do not commit local paths, downloaded runtimes, build output, private documents or
   third-party material without clear redistribution terms.
   `./scripts/source_tools.sh audit --root . --git-ref HEAD` checks a commit.

## 3. Set up a working copy (Linux x86_64)

You need `git`, `curl`, CMake, Ninja, `make`, a C and C++ compiler and Rust through `rustup`
(`rustup toolchain install 1.95.0 --component rustfmt,clippy`). Allow several gigabytes of disk.

```bash
git clone https://github.com/ContributionRich/Narwhal3D.git
cd Narwhal3D
./scripts/setup_dev_native.sh          # build and stage the native app
./narwhal3d.sh                         # launch it
./scripts/setup_dev_native.sh --gate   # components run_tests.sh needs
./run_tests.sh                         # full run; takes hours, GUI suites need a display
```

Downloads are pinned by hash and everything is staged in gitignored paths. A systemd user session
is optional; without one the test scripts bound memory with an address-space limit instead.

For quick iteration run one crate's tests with
`cargo +1.95.0 test --manifest-path native/<crate>/Cargo.toml --locked`.

## 4. Choose a task

The pinned issue [#101 "Start here"](https://github.com/ContributionRich/Narwhal3D/issues/101) lists the current priority order.

- **[`agent-ready`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3Aagent-ready)**:
  fully specified, with expected behaviour, files to read and the test to extend.
- **[`status: needs-info`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3A%22status%3A+needs-info%22)**:
  part of the behaviour is not defined. First post a short design comment (inputs, prompts,
  defaults, result, test). Mark behaviour you chose yourself with an `OURS:` code comment.
- **Umbrella issues** (label `roadmap`): pick one item, open an issue for it, then work on that.

Comment `Claiming #N: <slice>; files: <scope>; tests: <plan>`, then work on your own branch. If it is
already claimed, pick another or propose a disjoint slice. New files, export declarations and test
registration that the task needs are part of the task. Changes to safety or permissions,
destructive migrations and unrelated scope need explicit review.

## 5. Make the change

Read an existing command of the same kind first. Command sessions live in `native/command_core/src`
(prompts, options, refusals); the host applies their effects in `native/narwhal_host/src/app`, and
document changes go through `native/host_document`. An option without a handler keeps refusing by
name.

## 6. Prove it works

Run the narrowest suite first.

| What | Command (after section 3) |
|---|---|
| Rust crate tests | `cargo +1.95.0 test --manifest-path native/<crate>/Cargo.toml --locked` |
| Public-tree and docs checks | `./scripts/source_tools.sh project` |
| Fast checks (needs only `./scripts/bootstrap_dev_linux.sh`) | `./scripts/fast_checks.sh` |
| Full gate | `./run_tests.sh` (stops at the first failing suite) |

If you cannot run a required check, say exactly what was not run and open a draft pull request.

## 7. Open the pull request

- One bounded issue slice per pull request; use `Refs #123`, and `Closes #123` only when the whole issue is resolved.
- Describe what changed, which tests you ran with their output, the mutation you used to see the
  new test fail, and anything you could not run.
- Commit messages describe the change in plain words, with no product names of other CAD software.
- Do not commit `tools/`, `vendor/`, `native/*/target/`, `artifacts/`, or other generated files.
- Keep unrelated refactors out.


## 8. A prompt you can copy

> Read CONTRIBUTING.md and docs/contributing-with-ai.md. Pick one unclaimed open agent-ready issue,
> state a bounded claim and test plan, then implement it on a branch in Rust with tests. Make a
> deliberate breaking change, see the test fail, restore it. Keep geometry exact and one Undo step
> per action. Report what you could not run.
