# Rust automation mutation driver

Linux-only test orchestration, licensed GPL-3.0-or-later under the repository
LICENSE. Dependencies are pinned to existing serde_json 1.0.154 and sha2 0.10.9.
This tool replaces six retired Python orchestration drivers, not SDK clients or
production logic. It is not shipped in application packages and has no Windows
or other execution qualification.

## Invocation and required source gate

Requires Rust 1.95, systemd user scopes, GNU timeout, cached Cargo dependencies,
and an explicit bundled interpreter for retained SDK clients. Build outside
the repository, then invoke the resulting debug/automation-test-driver:

    cargo +1.95.0 build --locked --offline --manifest-path native/automation_test_driver/Cargo.toml --target-dir /absolute/outside/driver-build -j 1
    /absolute/outside/driver-build/debug/automation-test-driver --suite box --target-dir /absolute/outside/runs --python /absolute/bundled/python3.13
    /absolute/outside/driver-build/debug/automation-test-driver --suite plan --mutations --target-dir /absolute/outside/runs --python /absolute/bundled/python3.13

The shared run_tests.sh requires format, strict all-target Clippy, Rust/CLI/source
registration tests and all six suites with all 71 actual mutations. The driver
owns the heavy-build lock (`${NARWHAL_LOCK_DIR:-/tmp}/narwhal3d-heavy-build.lock`); never wrap it in a second holder of that
lock. It does not start a provider or modeling window.

| Retired orchestration | Rust suite | Entries | Default Rust filter |
|---|---|---:|---|
| test_ai_box_native.py | box | 4 | box_action::tests |
| test_ai_plan_native.py | plan --mutations | 18 | library + full original Rust tests |
| test_ai_v4_native.py | v4 --mutations | 42 | v4_ |
| test_ai_v6_review.py | v6 --mutations | 4 | v6_ |
| test_ai_v7_native.py | v7 | 1 | v7_review_clock |
| test_ai_v8_native.py | v8 | 2 | v8_display_projection |

Box/V7/V8 always mutate. Plan/V4/V6 require --mutations. --mutation-filter selects
a label substring. V4 --offset/--limit apply after filtering; empty selections
fail. --test is available for versioned Rust suites. V6/V7/V8 force 1024 MiB and
retain their historical external default target; prefer an explicit owned target.

The box and plan policies have no Python client any more: their baselines are the
`workflow_review_tests` and `workflow_plan_tests` modules of automation_core, and
each plan mutant runs the Rust test of the catalogued name through the same
`narwhal_workflow_json` C ABI. The actual SDK clients test_ai_primitives.py,
test_ai_accepted_review.py and test_ai_accepted_review_native.py remain public
and unchanged. Python remains necessary for these actual SDK/host ABI checks;
mutation planning and policy are not duplicated in Python.

## Immutable catalogs and historical anchors

All original labels, files, old/new replacements, ordering and test filters were
independently compared against the six originals before removal. Catalogs are
compiled into the executable, with immutable SHA-256 guards:

| Input | SHA-256 |
|---|---|
| Original 64-entry catalog | 17e701223652104d639fa219305d415eac6bebd4e3aa8286b6efa67734b44845 |
| Additional 7-entry catalog | bc47b79ce8148c6e183ac0e50c56915b546bbaab69a099955561e46beac7dd12 |
| Additional provenance | 4d9ce750aa65f1ac13a5b69f2c006b6b45abdbe751bad73e0adbecdc06ec7343 |
| Anchor overrides | 7ce8c84275afd01897cc7f2acdebc78798e56ff93aee63299f1408601b1e22b1 |
| Applied 64-entry catalog | 7f2d5151d8e3265bf7fc3e178cbcca45ffac44f0da79e56c8bb263fbe6fc975e |
| Combined execution catalog | 6629b3957fdd7e46af51a88cfdb304d87304f10592eb5425f0633d89a0e145aa |

Exactly two explicit V4 historical repairs preserve mutation meaning and test
filters: production_catalog selects tools before frame_schema, not the obsolete
adjacency to schema; canonical_result selects the original review-result guard,
not the newer modeling-result guard. Original anchors measured zero and two
matches. Override code checks historical counts and exact repaired scope; it
never silently retargets future source drift.

## Bounds and RED semantics

Each child has a validated systemd scope, no swap, 1024/1536 MiB compiler cap,
175-second scope lifetime, control-group termination and two-second stop timeout.
GNU timeout independently limits native operations to 170 seconds and SDK clients
to 30 seconds. Available memory must exceed the cap plus 4 GiB desktop headroom.
Missing resource/lock admission fails closed. Output tails are at most 512 KiB
per stream.

Targets are canonicalized outside the compile-time repository root; rebuild
when that checkout moves. Each campaign keeps a separate pristine baseline and
one stable private `mutation-source` / `mutation-target` pair. Before every mutant,
the entire mutation source slot is removed and copied from the captured baseline,
including removal of superseded extra files/directories. Copies are not hardlinks.
Complete source/manifests inventories are checked before and after execution;
capture drift, symlinks and unsupported inputs fail closed. Production snapshots
refuse build hooks and path dependencies. Live source is never mutated.

Every mutant runs package-scoped `cargo clean --package narwhal-automation` through
the same bounded runner before compilation. This is the Cargo **package** name,
not the `narwhal_automation` library name. It invalidates producer/test artifacts
while retaining dependencies: neither mtimes nor Cargo incremental fingerprints
are accepted as mutation identity proof. No mutation outcomes are cached. The
actual-Cargo unit fixture proves backdated GREEN / distinct RED / distinct RED /
restored GREEN, absence of cross-mutant source contamination, and dependency
artifact reuse; bypassing the clean makes that test fail.

`timings.jsonl` separately records command number, argv, build/resource class,
exit code, log filename and monotonic `elapsed_s` (including resource admission
and scope startup). Existing mutation receipt semantics are unchanged.
`summary.json` adds `campaign_elapsed_s` and `command_count`; campaign time starts
at CLI admission and ends after post-baseline/source checks, before optional V6
fixture controls. Pre/post baselines require
nonempty Rust tests, a library build and actual SDK assertions. Plan retains the
full original crate integration-test baseline.

Rust RED requires exit 101, a failed test and assertion panic. SDK RED requires
exit 1, positive unittest count, named failure and AssertionError. Compile errors,
startup errors, timeouts and zero-test selections are infrastructure failures,
never kills. Bounded logs, mutation JSONL and summaries distinguish KILLED,
SURVIVED and INFRA_FAILURE.

## V6 retained fixture controls

V6 validates the retained SDK publisher discovery receipt, exact test identity
and source/library/executable hashes. An absent receipt invokes the existing
explicit SDK fixture builder after releasing the heavy lock. An invalid existing
receipt fails closed without rebuilding or selecting a different backend.

Without --legacy-library, optional old-library behavior is explicitly not
qualified. An explicitly supplied library must not skip; CLI, environment and
CLI-precedence selection remain supported. The cached old library measured
for this conversion is rejected by the current SDK with
native_modeling_update_required. It is not reported as a passing legacy fixture;
the retained SDK client enforces the same behavior.

## #238 measured qualification

The four box mutants were requalified with the patched bundled Python, retaining
identical mutation receipts to the old run (all four KILLED, both baselines GREEN,
no infrastructure failures, source hash unchanged). Old retained command logs:
`/var/tmp/narwhal-automation-driver-fZxM4R/runs/run-1068861`; new logs:
`/var/tmp/narwhal-driver-238-qualification/run-1294944`.

Cargo-reported completion durations summed to 164.05 s old / 89.37 s new
(74.68 s or 45.5% lower). New measured campaign wall time was 90.46 s; the old
logs have no equivalent wall-time total. Compilation lines for the six sampled
common dependencies fell from 35 to 14: dependencies are still built separately
for pristine and mutant targets. Four bounded producer cleans cost 0.179 s total.
These are one-campaign measurements, not an all-71 or full-gate speedup claim.
The 71-entry registration remains covered; only box was run for this checkpoint.

Crate format, strict all-target Clippy and all 23 tests passed. Replacing the
forced clean with `cargo --version` made the actual-Cargo regression fail because
a backdated mutant incorrectly reused the pristine GREEN executable; restoring
the clean returned it to GREEN. No full gate was run for this checkpoint.

## Full-run timing and fail-fast integration checks

`run_tests.sh` prints `TIME: <suite> (<seconds>s)` and writes a TSV row after
every suite, including failures. The default receipt is a unique per-process file
under TMPDIR (or `/var/tmp`); its path is printed at startup, and it is removed when
the run passes. Every other per-run file lives in one run root that the EXIT trap removes. Set
`NARWHAL_TEST_TIMINGS_FILE` to choose an explicit receipt destination. Reusing an
explicit destination starts fresh evidence; it never skips a command or reuses a
previous verdict. Seconds are coarse elapsed wall time, including lock waits and
child setup, not CPU profiling. GUI suites still use the existing shared locks.

Four cheap native provenance/presentation and Windows/Linux source-contract
checks also run before the costly source-tools mutation tests. Their later full
suite invocations remain in place. These preflights are not a replacement full
gate and do not permit publishing after only focused tests. Rust tests execute
the actual shell function, check failure exit propagation and incremental timing,
and mutation-test the append and failure paths. A pinned dispatch witness rejects
omission of any original runner command or pure/Blender suite-array entry.

The same qualification round implements GitHub #239 (source-tools mutation-only
build profile, forced package invalidation and early explicit-manifest refusal)
and #240 (one admitted execution of each pure-core test binary, plus doc tests).
Only three audited read-only Python reference suites run concurrently, through
two workers; every other adapter suite remains sequential. Failure and timeout
controls still run, and all workers join before returning. The full runner keeps
its existing GUI and heavy-build locks.

`src/bin/runner-fixture.rs` replaces the Python fake-runtime engine in the shell
orchestration test. It is a test fixture only, not a Blender emulator or native
application service. The retained Python framework builds it once from current
source into an external temporary target, then exercises all original 21 tests
and their mutations against copied fake tools. No prebuilt fixture or prior
verdict is trusted. Independent parity qualification compared 614 paired cases,
618 log rows and four generated-executable actions per engine before retirement.
The full test fell from 395.32s to 35.26s in that comparison, including compilation.
