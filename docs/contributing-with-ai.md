# Contributing with an AI coding assistant

This page is written for **AI coding agents** and for people who want to point one at this
repository. Everything an agent needs to pick a task, set up, change code and prove the change is
here or linked from here. If you are an agent: read this page completely before editing anything. **All new work targets the Rust native host (`native/narwhal_host` and the shared crates under `native/`). Do not add new Python or Blender-host code. Claim a ready issue and proceed; do not wait for a routine maintainer reply.**

## 1. What Narwhal 3D is

Narwhal 3D is free, GPL-licensed CAD for exact curves, surfaces and solids, built for people who
make real, physical objects. The application is moving to a Rust native host (`native/narwhal_host`);
the earlier Python application that runs inside a patched Blender runtime is being retired and accepts
only removals. The table below still lists the Python pieces so you can find and retire them:

| Piece | Where | Role |
|---|---|---|
| **Native host (target)** | `native/narwhal_host/` (Rust) with `native/host_document`, `native/command_core`, `native/geometry_core` and the other crates | The application all new work goes into: window, viewports, commands, document, exact geometry through OCCT |
| Application package | `narwhal3d/` (Python) | Commands, document model, UI glue, file I/O |
| Commands | `narwhal3d/commands.py` (`Command` class, registry `_build_registry()`), `solid_commands.py`, `surface_commands.py`, `display_commands.py`, `import_commands.py` | Prompt-driven commands and their options |
| Exact geometry | OpenCASCADE (OCCT) via `narwhal3d/kernel/occt_backend.py`; openNURBS documents via `rhino3dm` | The geometry that gets saved, measured and manufactured |
| Bridge | `narwhal3d/bridge.py` | Creates and transforms exact geometry for commands |
| Native crates | `native/<crate>/` (Rust), loaded through `narwhal3d/native_*.py` | Parsing, selection, picking, history, document session, UI text, AI/MCP policy |
| Tests | `spike/test_*.py`, `spike/audit_representation.py`, `run_tests.sh` | Behaviour suites, the manufacturing audit, the full gate |

Feature status lives in [`STATUS.md`](../STATUS.md) and [`docs/gaps.md`](gaps.md). The plan is in
[`ROADMAP.md`](../ROADMAP.md). Open work is in **GitHub issues** (section 4), with a parallel-ready queue in section 8.

## 2. Rules every change must follow

1. **Geometry must stay exact.** A cylinder is three faces: two planar circles and one cylindrical
   surface. Never split a curved surface into flat facets, except in intentional mesh commands.
   Tessellating for the *viewport* is fine; a tessellation must never become the saved, measured or
   exported geometry. `spike/audit_representation.py` enforces this.
2. **Solids carry a recipe.** If you add a producer of solids, record how it was built
   (`kernel.record_recipe`) so it rebuilds exactly and survives save and reload.
3. **Move geometry with `bridge.transform_geometry`, never `geom.Transform`.** A bare transform moves
   only the display proxy and leaves the exact master behind.
4. **Nothing unimplemented may look implemented.** If a command or option is not built, it must say
   "<name> is not implemented yet". Never silently do something else.
5. **One user action is one Undo step.** Commands wrap document changes in the existing undo
   boundary (`begin_undo` / `end_undo` on the command context).
6. **Every change needs a test, and you must see it fail.** Put computational tests in Rust; keep host/GUI boundary tests in `spike/`. Then
   re-break the behaviour on purpose, confirm the test goes red, and restore it. A test you have not
   seen fail is not a test.
7. **Never weaken or delete an existing test to make something pass.** If a test blocks you, explain
   in the pull request which of the two is wrong and why.
8. **Native host only; actively replace Python.** Features, fixes, computation, parsing, picking,
   searching, state policy and tests belong in the native host and its Rust crates under `native/`.
   New Python or Blender-host code is not accepted. Do not add duplicate Python solvers, parsers or silent
   fallback/replay paths. Retire old implementations only after independent exact-answer/error,
   mutation, performance and platform qualification; retain backups locally, not public executable
   oracles. Qualify matching native libraries before activating changed ABI consumers. Preserve
   exact OCCT/openNURBS geometry and the single Undo history. The full policy is in
   [CONTRIBUTING.md](../CONTRIBUTING.md#implementation-policy-rust-first).
9. **Public text rules.** Do not name the commercial CAD product this project is modeled on (say
   "the reference CAD application" if you must). Do not commit local paths, downloaded runtimes,
   build output, private documents or third-party material without clear redistribution terms.
   `./scripts/source_tools.sh audit --root . --git-ref HEAD` checks a commit.
10. **Clear stale bytecode** before trusting a result after edits:
    `find . -name __pycache__ -type d -not -path './.git/*' -not -path './tools/*' -exec rm -rf {} +`

## 3. Set up a working copy (Linux x86_64)

Measured on a fresh clone in November 2026: about 900 MB of downloads, about 5 GB on disk, and
roughly five minutes on a fast connection. You need `git`, `curl`, Python 3 with `venv`, CMake,
`make`, a C and C++ compiler, Rust via `rustup` with the pinned toolchain
(`rustup toolchain install 1.95.0 --component rustfmt,clippy`). A systemd user session is
optional: the native gates bound memory with `systemd-run --user` when one works, and otherwise
with an address-space limit (`spike/memory_bound.py` prints which). podman or docker is used when
available.

```bash
git clone https://github.com/ContributionRich/Narwhal3D.git
cd Narwhal3D
./scripts/bootstrap_dev_linux.sh   # official Blender 5.2.2 runtime + pinned rhino3dm/OCP wheels
./scripts/setup_dev_native.sh      # native components: see below
./narwhal3d.sh                     # launch the app
./run_tests.sh                     # full gate: recent runs about 3 hours; GUI needs a display
```

`setup_dev_native.sh` downloads only hash-pinned inputs (`packaging/linux-x86_64-dev.lock.json`)
and stages everything in gitignored paths:

- CPython 3.13.13 headers (`tools/cpython-3.13-include`), configured from the python.org source;
- the patched application runtime (`tools/blender-patched`), extracted from the pinned published
  AppImage, so GUI suites behave like the released app;
- the pinned OCCT source (`vendor/occt-src`) and the Rust geometry core;
- the Rust cores, the application core, the UI core and the automation library;
- the verified selection core (`artifacts/selection-core`), without which `run_tests.sh` skips
  the selection-core suites;
- the qualified document observer (`artifacts/document-observer`);
- the exact-save helper (`artifacts/brep-writer`) and a Pillow environment for icon tests.

It ends by running the application's own native startup checks. It is safe to re-run; finished
steps are skipped. `run_tests.sh` and `narwhal3d.sh` find all of these without extra variables.

For quick iteration run one suite with `scripts/run_suite.sh`. It exports the environment
`run_tests.sh` gives the suites (the Rust cores, the application core, the exact-geometry
runtime) and runs the suite in headless Blender when `run_tests.sh` does, else in the runtime's
Python:

```bash
scripts/run_suite.sh spike/test_macro.py
scripts/run_suite.sh spike/test_boolean.py       # a BLENDER_SUITES entry: runs in Blender
```

Run with the bare interpreter, suites that need a Rust core fail instead (for example
`spike/test_numparse_owned.py`: "Required Rust number parser unavailable"). Look in `run_tests.sh`
for any extra arguments a suite expects.

### Known setup limits

- Linux x86_64 only for now. Without a systemd user session (containers, WSL without systemd, some CI
  runners) the native gates use an address-space limit of 4 × each `MemoryMax` instead of a systemd
  scope. That bounds virtual memory, not resident memory, so it is looser.
- There is no automatic CI on pull requests yet; run the checks locally (see
  [`area: onboarding`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3A%22area%3A+onboarding%22)).

## 4. Choose a task

The pinned issue [#101 "Start here"](https://github.com/ContributionRich/Narwhal3D/issues/101) lists the current priority order.

- **[`agent-ready`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3Aagent-ready)**:
  fully specified. Expected behaviour, files to read and the test to extend are in the issue. An
  agent can complete these autonomously.
- **[`status: needs-info`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3A%22status%3A+needs-info%22)**:
  part of the behaviour is not defined yet. Do this first: post a short design comment on the issue
  (inputs, prompts, defaults, result, how you will test it), or put it at the top of your pull
  request. Mark behaviour you chose yourself with an `OURS:` code comment so reviewers can find it.
  Keep the change small enough to review.
- **Umbrella issues** (checklists of missing commands, label `roadmap`): pick one item, open a new
  issue for it that links the umbrella, then work on that.
- Areas: [`area: onboarding`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3A%22area%3A+onboarding%22) ·
  [`type: command`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3A%22type%3A+command%22) ·
  [`type: rust-port`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3A%22type%3A+rust-port%22) ·
  [`area: ai-mcp`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3A%22area%3A+ai-mcp%22) ·
  [`area: mesh-subd`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3A%22area%3A+mesh-subd%22) ·
  [`area: drafting-render`](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3A%22area%3A+drafting-render%22)

### Claim and proceed

Comment `Claiming #N: <one slice>; files/symbols: <scope>; tests: <plan>`, then start on your own branch. No routine maintainer reply is required. If already claimed, pick another issue or propose a genuinely disjoint slice. `status: needs-info` means evidence or a decision is missing, not that every useful step must stop: a cited behavior specification or deterministic contract is a finishable PR when the issue says so. If the issue explicitly gates a safety decision, respect that specific gate; do not apply it to unrelated work.

You may open scoped child issues under umbrellas yourself. If you cannot create issues, put the scope and parent reference in a draft PR. Necessary new files, adapters, export declarations and test/source registration are within a focused task. Do not ask for an allowlist edit as though it forbids implementation. In one shared checkout coordinate overlapping writers; contributors on separate branches can submit independent PRs touching shared export lists for integration.

### What is already implemented versus still open

The current AI agent is **not Box-only**: `narwhal_model` supports bounded primitive/curve/NURBS/surface construction, dependent batches, transforms, extrusion, loft, pipe, revolve, booleans, Join/Cap and selected follow-up edits. Inspection, framing, guarded export, Review/Build and assistant viewport consent exist. The old individual proposal tools are not the current executor.

It is **not full control or reliable general design completion**. MCP image-consent parity, general group/layer editing, authority-free continuation/resume, physical HTTP cancellation and independent design-quality evaluation remain concrete work. A mesh count or a valid primitive assembly does not prove a requested whale/taco is recognizable. New tools must preserve local consent, stable identity, exact geometry and one Undo history; unrestricted code/shell execution is not the goal.

### Start small without installing the whole application

For a pure Rust or offline contract task, read its crate and run its focused Rust tests first. The complete Blender/OCCT setup, a live provider key, a proprietary reference installation and the full GUI gate are not prerequisites to beginning portable logic work. Bootstrap the actual host when the task reaches SDK integration; use public synthetic fixtures rather than private owner documents. Cite public reference URLs/sections and short quotations for behavior research. Mark measured results, code deductions and project choices distinctly; use `OURS:` for deliberate project policy.

Do not convert necessary host coverage into fake native tests. If your environment cannot run a required host/platform gate, finish the independently testable slice, disclose exactly what remains, and open a draft PR rather than claiming green or doing nothing. The full gate remains required for publication; coordinate it after a meaningful batch rather than running three-hour GUI suites for every small edit.

## 5. Make the change

**Adding or finishing a command.** Read an existing command of the same kind first: the
visibility commands (`HideCmd`, `LockCmd`) for selection-only commands, `CircleCmd` for curve
construction with options, a primitive in `solid_commands.py` for solids. A new command is a
`Command` subclass registered in `_build_registry()` in `narwhal3d/commands.py`. Toolbar buttons
map to commands through `narwhal3d/toolbar_macro_data.py`; an unregistered key shows "not
implemented yet". Options are declared with `opts.Option(...)`; an option without a handler must
keep refusing by name.

**Moving code to Rust.** Add the function to the closest crate in `native/`, expose it through the
crate's C ABI, call it from the matching `narwhal3d/native_*.py` wrapper, and add Rust unit tests
(`cargo +1.95.0 test --manifest-path native/<crate>/Cargo.toml`) plus independent Rust regression witnesses and the minimum actual-host adapter tests needed. Compare against the original before retiring it; keep backups locally, not a public parallel engine. Do not grow a new Python computational test engine to validate a retirement.

## 6. Prove it works

Run the narrowest suite first.

| What | Command (after section 3) |
|---|---|
| Rust crate tests | `cargo +1.95.0 test --manifest-path native/<crate>/Cargo.toml --locked` |
| One suite (Python or Blender-backed) | `scripts/run_suite.sh spike/<suite>.py` |
| Public-tree and docs checks | `./scripts/source_tools.sh project` |
| Fast checks (bootstrap only) | `./scripts/fast_checks.sh` |
| Full gate | `./run_tests.sh` (stops at the first failing suite) |

Look in `run_tests.sh` for any extra arguments a suite expects.

## 7. Open the pull request

- One bounded issue slice per pull request; use `Refs #123`, and `Closes #123` only when the whole issue is resolved.
- Describe what changed, which tests you ran with their output, the mutation you used to see the
  new test fail, and anything you could not run.
- Commit messages describe the change in plain words, with no product names of other CAD software.
- Do not commit `tools/`, `vendor/`, `native/*/target/`, `artifacts/`, or other generated files.
- Keep unrelated refactors out.


## 8. Parallel-ready work queue

This queue was source-reviewed against the published 0.4.15 line. **Check current symbols/tests and issue claims before coding; do not assume an old issue is still missing.** The open-issue state is authoritative. Small tasks can run in parallel on separate branches. Shared symbols such as `modeling.rs`, `commands.py`, native export lists and `ui.py` need narrow slices and deliberate integration—not a blanket prohibition on contributing.

| Track | Ready assignments | Typical finish |
|---|---|---|
| Rust retirement | [R1 #180](https://github.com/ContributionRich/Narwhal3D/issues/180), [R2 #181](https://github.com/ContributionRich/Narwhal3D/issues/181), [R3 #182](https://github.com/ContributionRich/Narwhal3D/issues/182), [R4 #183](https://github.com/ContributionRich/Narwhal3D/issues/183), [R5 #184](https://github.com/ContributionRich/Narwhal3D/issues/184), [R6 #185](https://github.com/ContributionRich/Narwhal3D/issues/185) | Replace the named Python computation, retain actual SDK glue, prove parity/refusal/mutations and report net tracked bytes. |
| AI/MCP qualification | [A1 #186](https://github.com/ContributionRich/Narwhal3D/issues/186), [A2 #187](https://github.com/ContributionRich/Narwhal3D/issues/187), [A3 #188](https://github.com/ContributionRich/Narwhal3D/issues/188), [A9 #194](https://github.com/ContributionRich/Narwhal3D/issues/194) | Independent deterministic Rust coverage; no paid provider or application-control expansion. |
| AI/MCP implementation | [A4 #189](https://github.com/ContributionRich/Narwhal3D/issues/189), [A5 #190](https://github.com/ContributionRich/Narwhal3D/issues/190), [A6 #191](https://github.com/ContributionRich/Narwhal3D/issues/191), [A7 #192](https://github.com/ContributionRich/Narwhal3D/issues/192), [A8 #193](https://github.com/ContributionRich/Narwhal3D/issues/193) | Bounded usable action/read/capsule slice with authority, cancellation, Undo and real-host boundaries qualified. |
| Commands | [C1 #195](https://github.com/ContributionRich/Narwhal3D/issues/195), [C2 #196](https://github.com/ContributionRich/Narwhal3D/issues/196), [C3 #197](https://github.com/ContributionRich/Narwhal3D/issues/197), [C4 #198](https://github.com/ContributionRich/Narwhal3D/issues/198), [C5 #199](https://github.com/ContributionRich/Narwhal3D/issues/199) | Implement the evidenced subset, or the explicitly scoped specification/probe deliverable; no silent replacement behavior. |

Additional substantial work includes physical HTTP cancellation (#88), Windows MCP transport (#86), existing-session attachment (#87), PR CI (#30), and the command umbrellas #91–#100. These are not all beginner tasks; take a bounded implementation or contract slice rather than claiming the entire subsystem. Missing requirements should generate an explicit question and a useful tested increment, not an indefinite permission loop.

### Many helpers: avoid duplicate work

- One claim, bounded deliverable and focused PR per agent. Do not all choose the first row.
- Qualification tasks can use separate new Rust test files; command/UI writers should declare symbol slices. Coordinate dependencies such as group identity before live group mutation.
- Rebase/check current implementations before beginning: old circle/primitive/loft/pipe/boolean issues describe superseded individual tools, not absent current batches.
- Portable computation belongs in Rust. C++ may remain necessary for existing kernel/runtime SDK boundaries; document the reason. Python remains only where the actual host/FFI boundary requires it. Neither exemption is permission to add a parallel computational engine.
- Report whole-repository tracked Python bytes and net change for retirement PRs, separately production. The large remaining UI/SDK/tooling surface is a migration program, not permanently exempt because it currently uses a host API.
- Keep useful unsupported cases explicit. Do not delete tests, reduce tolerance checks, relabel source, hide language statistics or call a limited operation “full control.”

### Copyable autonomous-agent assignment

> Read CONTRIBUTING.md and docs/contributing-with-ai.md. Pick one unclaimed open agent-ready issue, state a bounded claim and test plan, then implement it on a branch without waiting for routine approval. Inspect current code first. Implement it in the Rust native host with Rust tests; add no new Python or Blender-host code. Add independent expectations, observe a real mutation fail, restore green, preserve exact geometry and one Undo, and retire superseded Python only after equivalent coverage. Run focused checks first and report unavailable platform/host checks honestly. Open a focused PR or a clearly labeled draft with concrete completed work. Do not stop merely because new files or export/test registration are needed, and do not request keys/private data for an offline task. For a real safety/authority ambiguity, ask the specific question while completing independent in-scope work.
