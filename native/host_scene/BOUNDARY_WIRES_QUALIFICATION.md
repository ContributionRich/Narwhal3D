# Exact boundary-wire checkpoint (#1253)

## Implemented and executed

`Object::boundary_wires()` is the explicit production boundary-only iterator;
`narwhal_host::exact::tessellate` consumes it for both points and topological IDs.
It does not combine isocurves or face tessellation with the edge layer. The native
host intentionally combines the two independently identified edge/iso layers later
in `tess::wires_with_exact`. Explicit mesh objects retain their own polygon wires.
No document geometry, recipes, archives, file version or history was changed.

`host_scene/tests/boundary_wires.rs` replays a bounded, trusted fillet fixture using
existing ABI4 supervised-policy flag 1 (not a new untrusted replay entry point).
At world-units-per-pixel 0.1 and 0.01 it checks:

* 26 faces: six planes, twelve cylinders, eight spheres;
* 24 topological vertices and 48 unique drawable topological edges;
* nonempty edge samples and more display triangles than edges;
* zero requested isocurves, and unchanged exact input master bytes.

The 48 drawable-edge oracle is independently derived from the closed filleted-box
topology (24 vertices, 26 faces, Euler characteristic 2), not from display triangles.
OCCT also emits degenerate pole edges, excluded from drawing; their indices leave gaps.
The native-host integration test verifies the same topology and that every submitted
wire equals the current exact boundary/explicit-isocurve layer, including owner IDs.

Actual temporary production mutations, restored afterwards:

1. Add each display triangle loop to the C++ edge output: **RED**, 2852 vs 48 wires.
2. Map native-host edge points from isocurves instead of boundaries: **assertion RED**.
   An initial attempt hit a duplicate-symbol link failure when sharing a target with
   another clone; it is not counted. Separate private targets removed that artifact
   collision, then the assertion failure and restored GREEN were observed.

Restored checks: host_scene all five tests; native host boundary integration test;
scene strict all-target Clippy and native-host strict Clippy; rustfmt/diff checks.
All commands use the capped slice, nice19, jobs4, debug0, incremental0 and shared
build lock. Existing staged ABI4 geometry_core/source-built OCCT runtime is reused;
this checkpoint does not claim to rebuild or broadly qualify that runtime.

## Remaining acceptance; NOT a completed patch retirement

No patched-runtime filleted-box pixel reference is claimed. Searches included the
tracked golden/reference/image paths, `spike/public_ui_report.py` (fillet selection
and contour captures), `spike/test_preview_responsiveness_gui.py` (generated live
fillet pixel NPZ), `native/ui_core/tests/data/brep_preview_wireframe_golden.json`,
and `spike/fixtures/native_{painter,scene}_expected.json`. Painter references are
chrome crop hashes, scene references are scene-publication facts, and the preview
wireframe golden is draw data, not a patched-runtime rendering of this fixture.
The README points to `spike/cad_wire_gui_check.py`, but that file is absent at the
pinned base. None of these proves the issue's independent pixel comparison.

Need the actual patched-runtime reference, its camera/render configuration and
comparison tolerance to complete acceptance 2. No new native golden is substituted.
The patch, Rust patcher and Linux/Windows builder/provenance references are retained
until that replacement qualification is available. Acceptance 3 is therefore OPEN,
not quietly counted as implemented. No Blender build, GUI or remote run was made.

## Follow-up: source retirement and independent native pixel witness

The patch and Rust applicator are now removed, along with their README section,
Linux/Windows application/check/compilation steps, Windows required API/binary
marker, packaging/provenance/publication/audit inputs, and obsolete patcher gate
registrations. Original files are backed up only in local ignored storage.
Existing native-host exact gate execution runs the replacement integration tests.
Legacy provenance tests retain every unrelated guard; the obsolete patcher-only
fixture/method is retired with the removed engine, not bypassed. Synthetic Linux
provenance: 17 tests GREEN; Windows build contracts: 126/126 GREEN; deferred-present
contracts and actual Rust provenance serializer witness GREEN.

Four native-host boundary integration tests now pass, including:

* Actual explicit mesh wires retain all five true unique edges of two triangles,
  including their diagonal. This policy is NOT applied to analytic-solid display
  triangles. Suppressing actual mesh wires caused assertion RED101 (0 vs 5).
* Offscreen native pixels on the filleted box's planar top face contain the genuine
  x=5/y=5 isocurves but no triangulation diagonals elsewhere in its interior.
  Deliberately feeding the production C++ display triangles into boundary output
  caused this pixel assertion to fail (RED101), independently of the edge-count
  assertion. Restored all four integration tests GREEN.
* Restoring the retired patch, or its builder input, causes the retirement test to
  fail; each mutation was observed assertion RED101, then restored GREEN.

The gate runner's reviewed dispatch identity changes only for the removed patcher
compile/test pair; normalized historical base identity is unchanged. The two
retired addition records are removed, and all remaining-suite omission mutations
still fail. Actual runner_timing: 8/8 GREEN, strict test-target Clippy and fmt GREEN.
Host and source-tools strict all-target Clippy/fmt, shell syntax and diff checks
pass. No actual Blender/source release build is run or claimed.

Whole-repository tracked Python: **16,434,680 -> 16,431,947 bytes, net -2,733**,
including all legacy-test/metadata adjustments. No new Python implementation.

**Final independent comparison remains BLOCKED:** the native pixel witness above
is a mathematical no-triangle-wire witness, NOT a comparison to the patched-runtime
reference required by issue acceptance 2. Need that reference plus camera/render
configuration and tolerance. No native golden was invented as its replacement.
Source retirement (acceptance 3) now is implemented; the earlier retained-patch
statement describes the initial checkpoint and is superseded by this follow-up.
Full integration/cross-GPU/Windows runtime qualification remains separate.
