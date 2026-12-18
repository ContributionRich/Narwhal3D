# Scoped qualification — 2026-12-17

Base: `2b31ba99ec5d06994c064d380d0a76a8b4a51627`.
Branch: `gpt-host-snaps`. This is a partial T8 checkpoint; see README coverage table.
Only the new `native/host_snaps` crate changed. No Python added or retired.
No network, GUI/Blender, core modifications or document-geometry mutation.

## Actual commands/results

All Cargo invocations used toolchain 1.95.0, offline mode, a crate-local target
directory, common build flock and the required systemd scope with MemoryMax=4G,
CPUWeight=1, IOWeight=1, nice -n19 and CARGO_BUILD_JOBS=2. Live queue was read
after each step. RUN/new three-local-worker gate rule checked after acquiring
lock; MemAvailable >=12582912 kB required before starting each build command.
Initial low-memory attempts refused before Cargo. One optional marker-mutation
attempt timed out waiting for the lock (no mutation executed), then a bounded
final validation obtained the lock normally. No other worker was interrupted.

Final validation after all source mutations restored (MemAvailable 20173592 kB):

```
cargo +1.95.0 test --offline --locked --manifest-path native/host_snaps/Cargo.toml
running 23 tests
test result: ok. 23 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

Also 0 unit and 0 doc tests, both successful. All 23 tests are Rust external
integration/golden tests in `tests/golden.rs`, including a witness for every
requested mode, exact rational circle positions, trim/seam handling, first-point
suppression, rotated CPlane extrema, perspective line Near, stable identity/ties,
Near fallback, inclusive/zero aperture, all mode labels/marker coordinates,
hidden/locked targets, malformed records, resource bounds and explicit refusals.

```
cargo +1.95.0 fmt --manifest-path native/host_snaps/Cargo.toml -- --check
# exit 0, no diff
cargo +1.95.0 clippy --offline --locked --manifest-path native/host_snaps/Cargo.toml --all-targets -- -D warnings
# Finished dev profile successfully, no diagnostics
```

Full app gate and cross-platform runtime qualification NOT run. Host projection
bitwise parity is NOT claimed (f64 here versus Blender float32 boundary).

## Actual deliberate RED results

Each production-source mutation was isolated, applied only inside this crate,
run against a focused Rust golden test, and restored by an EXIT trap. Source
restoration was compared to the pristine copy; final all-tests run above is green.
No test was weakened and no expected result regenerated.

1. Aperture `d <= radius` -> `d < radius`:
   `aperture_inclusive_zero_and_outside` FAILED, no candidate at the inclusive
   10px boundary (`Option::unwrap` on None). 0 passed, 1 failed, 20 filtered.
2. Compute Near even when discrete candidates exist:
   `near_is_fallback_even_when_closer_than_end` FAILED: left Near, right End.
   0 passed, 1 failed, 20 filtered.
3. Replace rational quarter-circle weight sqrt(1/2) by 1:
   `rational_circle_evaluation_not_chord` FAILED:
   `[4.998024779605145,4.123729843778549,0]` differs from independent analytic
   `[4.996053456856544,4.125581039058627,0]`.
   0 passed, 1 failed, 20 filtered.
4. Reverse mode tie priority:
   `priority_and_stable_target_ties` FAILED: left End, right Cen.
   0 passed, 1 failed, 22 filtered.

All four were actual assertion failures after successful compilation, not
compiler errors. Optional marker-offset mutation was NOT executed and is not
counted as evidence. Full coverage does not mean every numerical degeneracy is
qualified: overlap/parallel and unsupported general roots remain named refusals.
