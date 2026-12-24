# Contributing to Narwhal 3D

Narwhal 3D welcomes focused fixes, tests, documentation, and one-command feature contributions.

**AI coding agents, and people directing one:** start with [docs/contributing-with-ai.md](docs/contributing-with-ai.md). It has the measured setup steps, the checks that run in a clean clone, the rules every change must follow, and how to pick an issue.

## Native host only

**All new work targets the native host.** The application is moving from the Python/Blender-hosted app to the Rust native host (`native/narwhal_host`, built on the shared crates under `native/`). Contributions follow these rules:

- Implement features and fixes in the native host and the Rust crates it uses. Do not add new Python modules, Python features or Blender-host code (`narwhal3d/`, `blender_patches/`, Blender-backed `spike/` suites). Changes there are accepted only when they remove code, or keep an existing gate passing while its native replacement lands.
- Every change ships with Rust tests (`cargo +1.95.0 test --manifest-path native/<crate>/Cargo.toml`). Show the test red against a deliberately broken behaviour, then green once restored, and say so in the pull request.
- Geometry stays exact: curved surfaces remain analytic or NURBS surfaces in Open CASCADE/openNURBS, never facets, outside intentional mesh commands.
- Nothing unimplemented may look implemented, and one user action stays one Undo step.

The pull-request template carries this checklist. The sections below explain the retirement rules for code that already exists.

## There is plenty of work — start without a permission loop

**Native-only does not mean “do nothing until it is finished.”** The goal is near-zero Python across the repository. Portable algorithms, policy and features belong in Rust on the native host; C++ remains only at existing kernel SDK boundaries. You can finish commands, build AI/MCP capabilities, improve interaction, or retire Python tooling. A conversion must actually remove its superseded engine, not just add Rust beside it.

Start with the [ready task queue](docs/contributing-with-ai.md#8-parallel-ready-work-queue) or [open `agent-ready` issues](https://github.com/ContributionRich/Narwhal3D/issues?q=is%3Aissue+is%3Aopen+label%3Aagent-ready). These are independently claimable assignments with source anchors and acceptance criteria. **Comment with your bounded scope and proceed on your branch; you do not need to wait for a routine maintainer reply.** Check for another active claim first. Necessary new modules, tests, adapters and export/registration updates are part of the task—not reasons to stop and ask permission for each file. Changes to safety/authority, destructive migration or unrelated scope still require explicit review.

Use the current public guide and issue contracts. Local maintainer work queues and private reference material are not prerequisites. Do not infer that a legacy disabled proposal tool means the current AI batch action is missing. Conversely, existing primitives do not mean the assistant can reliably model any requested design.

## Licence

Narwhal 3D project code is **GPL-3.0-or-later**. By submitting a contribution, you agree that it may be distributed under that licence. Contributions and new dependencies must be GPL-compatible. Third-party components keep their own licences and must be recorded in `THIRD_PARTY_NOTICES` and `licenses/` when applicable.

## Implementation policy: Rust first

**The active work is replacing Python, not expanding it.** This applies to human and AI contributors now, not only after feature completion.

- Implement new computation, parsing, iteration, selection, projection, data processing, state/queue policy and performance-sensitive logic in the closest Rust crate under `native/`.
- New Python is not accepted (see [Native host only](#native-host-only)). Existing Python is retired, not extended; it is not permission to add more.
- Put computational regression engines and case loops in Rust tests. Keep independently captured expectations; Python host/GUI/process tests are appropriate only for the boundary they actually exercise.
- Do not add a second Python implementation or silently replay legacy algorithms when Rust is missing, stale or refuses input. Required native paths must report actionable installation/protocol errors without partially changing the document.
- Retire replaced code only after independent parity, refusal/error, mutation, performance and supported-platform qualification. Preserve originals in a local ignored backup, not executable public reference engines. Do not delete necessary host glue or unconverted behavior to improve language statistics.
- Track every Python twin of a shipped native replacement in the retirement ledger until it is deleted; see [docs/PYTHON_RETIREMENT.md](docs/PYTHON_RETIREMENT.md) for the twin → retire-ready → retired lifecycle and its check.
- Preserve exact OCCT/openNURBS manufacturing geometry, historical project compatibility and the existing single Undo history. Rust coordination/display acceleration must never substitute a tessellated proxy for exact geometry.
- New or changed native exports must have safe metadata/capacity/error contracts and matching qualified native libraries before live callers are activated. Account for platform math and package/runtime effects; Linux tests alone do not certify Windows.

The long-term goal is **basically zero Python throughout the public repository**:
application code, tests, probes, build/release scripts, tooling and startup code.
Remaining host integration is a migration constraint, not a permanent exemption.
Do not offset application retirement with large new Python validation suites.

At each published conversion checkpoint, report **whole-repository tracked Python
bytes and net change**, separately from application-only changes. Explain any net
increase. Include removal of superseded implementations, redundant tests and unused
helpers once equivalent coverage and real mutation failures are proven; retain
necessary actual-host/API coverage until its replacement is qualified.

GitHub must reflect genuine source removal: never use Linguist exclusions, file
renaming, vendoring or generated-file labels to disguise remaining Python. No
blanket rewrite, relaxed test or deletion of working behavior is acceptable.

## Start with one bounded task

Choose a bounded command issue or a ready Rust/AI assignment. Some tasks are implementation, some qualification, and some explicitly finishable behavior specifications; the issue states which. Claim by comment, then proceed without a routine approval wait. Keep the pull request focused on the claimed slice and its tests.

A command contribution should include:

1. A clear prompt and explicit handling for unsupported options.
2. Focused tests covering success, invalid input, selection behavior, and Undo/Redo when the document changes.
3. A mutation check: temporarily break the new behavior, confirm the focused test fails, then restore it.
4. No silent fallback to a different command or geometry type.
5. Updated menu or toolbar wiring only when the command is actually runnable.

## Geometry rule

Manufacturing geometry must remain exact. Curved document geometry must not be replaced with planar facets. Tessellation is appropriate for viewport display, but it must never become the object used for measurement, booleans, save, or manufacturing export.

When a command creates or modifies solids:

- use the existing Open CASCADE master/recipe path;
- preserve analytic surfaces and airtightness;
- refuse unsupported exact operations by name instead of silently producing a mesh;
- add representation and round-trip coverage where relevant.

## Running the checks

Set up as described in [docs/contributing-with-ai.md](docs/contributing-with-ai.md#3-set-up-a-working-copy-linux-x86_64). In short:

```bash
./scripts/bootstrap_dev_linux.sh
./scripts/setup_dev_native.sh
./run_tests.sh
./uishot.sh
```

During development, run the narrowest relevant test first: `scripts/run_suite.sh spike/<suite>.py` runs one suite with the environment `./run_tests.sh` gives it. The full suite includes the manufacturing representation audit and a real-window UI acceptance report.

For a quick check that needs only `./scripts/bootstrap_dev_linux.sh` and the pinned Rust toolchain, run `./scripts/fast_checks.sh`. It builds the pure-core library, runs the packaging self-checks, the pure-core source gate and the suites that work without the patched runtime or the document observer, prints each step's name and exits non-zero if any step fails. It is a subset of `./run_tests.sh`, not a replacement.

### Keeping qualification efficient without reducing coverage

The full runner prints a duration for each suite and writes incremental TSV evidence
under TMPDIR (default `/var/tmp`); the path is printed at startup, and the file is kept
only when the run fails (the log carries every `TIME:` line). Set
`NARWHAL_TEST_TIMINGS_FILE` for an explicit destination. Timings include setup and
lock waits. They are measurements, never cached test verdicts. Cheap native
provenance/platform preflights run before expensive mutation campaigns so integration
drift fails early; the later full-suite checks remain mandatory.

Automation mutants reuse dependency build artifacts in a private stable build slot,
but reset every input and forcibly invalidate the producer package for every mutant.
Source-tools producer campaigns use a separate mutation-only build profile and retain
every baseline, RED and restored-GREEN invocation. The production CLI is still built
and qualified in release mode. Pure-core qualification compiles its harness inventory
once, executes each unit/integration binary once without filtering, and separately
runs doc tests. Three audited read-only reference suites use two workers; the
remaining adapter suites stay sequential, and GUI locks are unchanged. The shell
orchestration fixture is compiled from Rust once per test class instead of starting
a Python fake-runtime engine for each simulated tool invocation. All original
assertions and failure mutations remain. No mutation outcomes or missing-suite
evidence may be substituted.

An audit with missing explicit required files reports those omissions first; compiler,
import-closure and unrelated content diagnostics resume after the manifest is repaired.
Complete-manifest audits and per-file omission tests still use the real audit producer.

Before submitting:

```bash
find . -name __pycache__ -type d -not -path './.git/*' -not -path './tools/*' -exec rm -rf {} +
git diff --check
```

Do not commit downloaded runtimes, build trees, private documents, generated test artifacts, or third-party material without verified redistribution terms.

## Native automation mutation tooling

The Linux-only Rust `native/automation_test_driver` replaces six retired Python
orchestration drivers. `./run_tests.sh` requires format, strict Clippy,
Rust/CLI/source-registration tests and all 71 actual mutations across box, plan,
V4, V6, V7 and V8. Actual SDK clients remain Python and remain required.

For focused invocations, external targets, explicit SDK interpreter, resource/lock
admission, immutable catalogs and optional legacy-fixture limits, see
[the driver guide](native/automation_test_driver/README.md). Never put mutation
targets or scratch worktrees inside the repository. This is source-test tooling,
not a Windows application capability or a published-release change.

### Authored UI content qualification

Rust UI content/menu changes require the independent content13 typed corpus,
source/provenance guards, actual-host facade tests and eight producer mutations,
as well as all existing editor/popup/transcript checks. `run_tests.sh` registers
the explicit host and mutation targets. Do not replace frozen expected content
with output recaptured from the new implementation. The mandatory UI ABI now
contains 20 exports; old content-less libraries must fail closed.

### Exact joint editing and native close qualification

`narwhal_pure_core_remove_join_cv_v1` is a required additive ABI-1 export. Source,
portable-builder and startup probes must preserve retained coefficients and reject
invalid joints/short outputs without writes. The actual-host regression is
`spike/test_polycurve_joint_delete.py`; it also exercises Delete, Undo and reload.

The Linux close hook is patched by `blender_patches/apply_preclose.rs`. Its Rust
patcher tests are mandatory; an explicitly supplied `NARWHAL_BLENDER_SOURCE` also
runs `spike/test_preclose.rs` against the actual patched C++. A qualified candidate
can be tested without replacing the installed runtime using `NARWHAL_RUNTIME_ROOT`.
The isolated GUI qualifier requires the explicit `NARWHAL_GUI_*` inputs described
by `native/application_core/examples/qualify_preclose_gui.rs`, including exact
application/binary hashes. It creates its own display and processes; never point it
at an owner session. Keep the original candidate-build provenance and record new
integrated-source/release-core qualification separately.
