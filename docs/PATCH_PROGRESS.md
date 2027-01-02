# Patch review fixes progress

Branch: `fix/patch-review-tasks` (from a055ec77, PR #1982).
Note: the working tree already had uncommitted changes in `native/narwhal_host/src/{app.rs,app/boolean_bg.rs,app/patch.rs,app/shape_cmds.rs,document.rs}` (double-click Patch/BlendSrf edit). They are NOT ours and are not touched or committed unless a task changes those files.

## Tasks

| Task | Status | Notes |
| --- | --- | --- |
| T1 Honest G1/G2 gate | done | Added `native/smart_patch/tests/patch_gate_oracle.rs` (G1 square, G1 loop, G2 loop); unfaded `angle_deg`/`curv_rel`; eased fields `angle_eased_deg`/`curv_eased_rel` used only by auto ladder/score. |
| T2 Gate position gap | pending | |
| T3 LoopFill preview named fields | pending | |
| T4 BlendSrf G2 factor 1.0 | pending | |
| T5 Final-face verifier | pending | |
| T6 Auto ladder CV count + time budget | pending | |
| T7 Preview solve off UI thread | pending | |
| T8 Own help text | pending | |

## NEXT

T2: gate position gap too using `gap_rel` x size; keep `tol.max(2.0 * max_gap)` from rescuing a bad fit. Write a test first (geometry_core patch unit test + oracle if needed).

## Decisions

- Working tree had unrelated modified host files at start; leave them alone.

## Test commands and last results

- `cargo test --locked --test patch_gate_oracle` in native/smart_patch: 3 passed (before fix all 3 failed on old fields/fixtures).
- `cargo test --locked` in native/smart_patch: all passed (56 lib, 21 geometry, 3 oracle, 3 proptest, 1 smoke, crates).
- geometry_core `cargo test --locked patch::tests` with OCCT env (`NARWHAL_OCCT_SOURCE_DIR=/Users/diegobaez/GITHUB/NARWHAL/tools/occt-patched/src`, `NARWHAL_OCCT_LIB_DIR=.../lib`, `DYLD_LIBRARY_PATH=.../lib`): 24 passed.

## Files touched

- docs/PATCH_PROGRESS.md
- native/smart_patch/tests/patch_gate_oracle.rs
- native/smart_patch/src/square.rs
- native/smart_patch/src/loopfill.rs
- native/geometry_core/src/patch.rs

## Open problems

- `cargo test --locked --test patch_gate_oracle` in native/smart_patch: 3 passed (before fix all 3 failed on old fields/fixtures).
- `cargo test --locked` in native/smart_patch: all passed (56 lib, 21 geometry, 3 oracle, 3 proptest, 1 smoke, crates).
- geometry_core `cargo test --locked patch::tests` with OCCT env (`NARWHAL_OCCT_SOURCE_DIR=/Users/diegobaez/GITHUB/NARWHAL/tools/occt-patched/src`, `NARWHAL_OCCT_LIB_DIR=.../lib`, `DYLD_LIBRARY_PATH=.../lib`): 24 passed.
