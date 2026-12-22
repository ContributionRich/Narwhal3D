# Live-preview qualification: Curve and session construction plans

## Scope

Issue #1140 gap fix, based on `d3e2badd`.

MEASURED on that base through actual `App` input and projected preview marks:

- Curve showed only the last control edge, not the control-point NURBS.
- Box at the height prompt showed a rubber band instead of the box edges.
- command_core already supplied exact Rectangle/Plane/Box preview curves, but
  the host did not consume them.

The host now requests those existing curves on a private cursor snapshot and
samples them only for display. Curve uses its effective session Degree and the
same existing exact NURBS builder as its final effect. No preview samples enter
objects, archives, exact masters, recipes or history. No new geometry engine,
Python, ABI, dependency, or persistent state is introduced.

## Actual API witnesses

Four added App tests cover the missing cubic midpoint, Box height edges in the
Front view, cursor-dependent movement for Curve/Rectangle/Plane/Box, unchanged
picked points and existing document objects, immediate Escape cleanup, absence
of preview Undo records, final-only publication, and one Undo of the final edit.
Degrees 2 and 3 retain four exact control points and the preview samples match
the committed NURBS evaluated through the same display sampler. The literal
cubic midpoint witness independently distinguishes the curve from its control
polygon.

## Qualification

All commands below used the shared build lock, capped slice, nice 19, four Cargo
jobs, debug information disabled and incremental compilation disabled. The
geometry core, exact host worker and converter supervisor were built from this
checkout using the pinned existing openNURBS and OCCT inputs.

- `cargo test --offline --locked --manifest-path native/narwhal_host/Cargo.toml --features exact`:
  393 library tests passed, one existing ignored; 17 integration tests passed;
  binary/doc test targets passed with zero tests. Includes offscreen rendering,
  no desktop window.
- `cargo fmt --manifest-path native/narwhal_host/Cargo.toml -- --check`: passed.
- All-target exact Clippy with `-D warnings`: four unchanged baseline diagnostics
  in `curve_cmds.rs` (redundant_closure, unnecessary_map_or) and `ui.rs`
  (two doc_lazy_continuation diagnostics). Reproduced on the pristine pinned
  source and on the final source. Passed with only those three baseline lint
  categories allowed on the command line. No source lint suppressions added.
- `git diff --check`: passed.

Six separate production mutations each produced assertion failure (exit 101),
then restored focused GREEN, also rerun against the exact-enabled build:

1. Replace Curve's degree with degree 1: cubic midpoint missing.
2. Discard session preview curves: Box height edge missing.
3. Ignore the live Degree=2 option: preview/commit equality fails.
4. Bypass the host preview hook: curve and box regressions fail.
5. Retain previous preview marks on cancellation: Escape cleanup fails.
6. Clear document objects during a Curve preview: document-isolation fails.

Initial nonexact broad testing lacked geometry_core linkage (291 passed,
12 failed); this was resolved by building/configuring the actual exact core,
host worker and supervisor, not by weakening or excluding tests. An initial
new unnecessary cast was fixed before final Clippy qualification.

This is a qualified fix for the demonstrated gaps, not a claim that every
possible command/option in #1140 has been audited. No complete desktop,
cross-platform, cross-GPU or release gate is claimed. No GUI, Blender build,
remote execution or publication was performed.
